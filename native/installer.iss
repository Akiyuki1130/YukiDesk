; 使用 package.ps1 从本轮 Cargo 构建结果打包，避免残留文件混入。
#ifndef ARCH
  #error ARCH is required
#endif
#ifndef AppExe
  #error AppExe is required
#endif
#ifndef ReleaseVersion
  #error ReleaseVersion is required
#endif
#if (ARCH != "x64") && (ARCH != "arm64")
  #error ARCH must be x64 or arm64
#endif
#define FileVersion GetVersionNumbersString(AppExe)
#define Title "YukiDesk"

[Setup]
AppId={{7C4B6E5A-2D93-4B18-9F61-0A8C3E52D7F01}
AppName={#Title}
AppVersion={#ReleaseVersion}
AppPublisher=Akiyuki1130
AppPublisherURL=https://github.com/Akiyuki1130/YukiDesk
AppUpdatesURL=https://github.com/Akiyuki1130/YukiDesk/releases
VersionInfoVersion={#FileVersion}
VersionInfoProductName=YukiDesk
VersionInfoDescription={#Title} Setup
DefaultDirName={autopf}\YukiDesk
UsePreviousAppDir=yes
DefaultGroupName={#Title}
DisableProgramGroupPage=yes
DisableDirPage=yes
UninstallDisplayName={#Title}
UninstallDisplayIcon={app}\YukiDesk.exe
OutputDir=installers
OutputBaseFileName=YukiDesk-Setup-{#ARCH}-{#ReleaseVersion}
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
RestartApplications=no
ChangesAssociations=yes

[Languages]
Name: "chinesesimplified"; MessagesFile: "..\ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#AppExe}"; DestDir: "{app}"; DestName: "YukiDesk.exe"; Flags: ignoreversion
Source: "..\Assets\Search\Unihan-LICENSE.txt"; DestDir: "{app}\Licenses"; Flags: ignoreversion
Source: "THIRD-PARTY.txt"; DestDir: "{app}\Licenses"; Flags: ignoreversion
Source: "LGPL-2.1.txt"; DestDir: "{app}\Licenses"; Flags: ignoreversion

[Icons]
Name: "{group}\{#Title}"; Filename: "{app}\YukiDesk.exe"; AppUserModelID: "Akiyuki1130.YukiDesk"
Name: "{autodesktop}\{#Title}"; Filename: "{app}\YukiDesk.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\YukiDesk.exe"; Flags: nowait runasoriginaluser; Check: ShouldLaunchYukiDesk

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\';
  PreviousKey = '{7C4B6E5A-2D93-4B18-9F61-0A8C3E52D7F01}_is1';
  PreviewKey = '{B351E460-9541-47EA-B3F9-59722A52330B}_is1';

var
  Legacy, Preview, PreviewStartup: Boolean;
  PreviewDir: String;

function FindYukiWindow(ClassName, WindowName: String): HWND;
  external 'FindWindowW@user32.dll stdcall';

function CreateFileW(lpFileName: String; dwDesiredAccess, dwShareMode: Cardinal;
  lpSecurityAttributes: LongWord; dwCreationDisposition, dwFlagsAndAttributes: Cardinal;
  hTemplateFile: THandle): THandle;
  external 'CreateFileW@kernel32.dll stdcall';

function CloseFileHandle(hObject: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';

function IsFileWritableExclusive(const FileName: String): Boolean;
var
  H: THandle;
begin
  if not FileExists(FileName) then begin
    Result := True;
    Exit;
  end;
  H := CreateFileW(FileName, $40000000, 0, 0, 3, $80, 0);
  if (H <> 0) and (H <> $FFFFFFFF) then begin
    CloseFileHandle(H);
    Result := True;
  end else
    Result := False;
end;

function SameInstall(const Id, Dir: String): Boolean;
var
  Installed: String;
begin
  Result := RegQueryStringValue(HKCU, UninstallKey + Id, 'InstallLocation', Installed)
    and (CompareText(RemoveBackslashUnlessRoot(Installed), Dir) = 0);
end;

function ShouldLaunchYukiDesk(): Boolean;
var
  I: Integer;
begin
  Result := True;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/NOLAUNCH') = 0 then begin
      Result := False;
      Exit;
    end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Dir, Value: String;
  Window: HWND;
  I: Integer;
begin
  Result := '';
  Dir := RemoveBackslashUnlessRoot(ExpandFileName(ExpandConstant('{app}')));
  Legacy := SameInstall(PreviousKey, Dir) and FileExists(Dir + '\YukiDesk.dll')
    and FileExists(Dir + '\YukiDesk.deps.json');
  PreviewDir := ExpandConstant('{localappdata}\Programs\YukiDesk Native');
  Preview := SameInstall(PreviewKey, PreviewDir)
    and (CompareText(Dir, PreviewDir) <> 0)
    and RegQueryStringValue(HKCU, UninstallKey + PreviewKey, 'UninstallString', Value)
    and (CompareText(RemoveQuotes(Value), PreviewDir + '\unins000.exe') = 0)
    and FileExists(PreviewDir + '\unins000.exe');
  PreviewStartup := Preview and RegQueryStringValue(HKCU, RunKey, 'YukiDesk.Native', Value)
    and (CompareText(RemoveQuotes(Value), PreviewDir + '\YukiDesk.exe') = 0);
  Window := FindYukiWindow('YukiDesk.Native.3', 'YukiDesk');
  if Window <> 0 then begin
    PostMessage(Window, $0010, 0, 0);
    for I := 1 to 60 do begin
      if FindYukiWindow('YukiDesk.Native.3', 'YukiDesk') = 0 then Break;
      Sleep(50);
    end;
    if FindYukiWindow('YukiDesk.Native.3', 'YukiDesk') <> 0 then begin
      Result := '请先完成正在进行的文件操作，并从托盘退出 YukiDesk。';
      Exit;
    end;
  end;
  // 等待主进程完成退出落盘以及提权温度子进程（--temperature-session）彻底释放 YukiDesk.exe 映像锁。
  for I := 1 to 50 do begin
    if IsFileWritableExclusive(Dir + '\YukiDesk.exe') then Break;
    Sleep(100);
  end;
  if not IsFileWritableExclusive(Dir + '\YukiDesk.exe') then
    Result := 'YukiDesk.exe 仍被进程占用，请关闭 YukiDesk 及温度监测进程后重试。';
end;

// 仅在原目录覆盖成功后，按 2.x 自带的本地依赖清单清理已退役的运行时。
// 不使用通配符删除，也不从清单拼接路径，保留用户添加的文件。
procedure CleanRuntime(const Dir: String);
var
  Data: AnsiString;
  Deps: String;
  FileInfo: TFindRec;
begin
  if not LoadStringFromFile(Dir + 'YukiDesk.deps.json', Data) then Exit;
  Deps := String(Data);
  if Pos('"YukiDesk.dll"', Deps) = 0 then Exit;
  if FindFirst(Dir + '*.dll', FileInfo) then
  try
    repeat
      if (FileInfo.Attributes and FILE_ATTRIBUTE_DIRECTORY = 0)
        and (Pos('"' + FileInfo.Name + '"', Deps) > 0) then
        DeleteFile(Dir + FileInfo.Name);
    until not FindNext(FileInfo);
  finally
    FindClose(FileInfo);
  end;
  if Pos('"createdump.exe"', Deps) > 0 then DeleteFile(Dir + 'createdump.exe');
  DeleteFile(Dir + 'YukiDesk.runtimeconfig.json');
  DeleteFile(Dir + 'yukidesk.runtime');
  DeleteFile(Dir + 'YukiDesk.deps.json');
  DeleteFile(Dir + 'Assets\Fonts\ResourceHanRoundedSC-Regular.ttf');
  DeleteFile(Dir + 'Assets\Fonts\ResourceHanRoundedSC-Medium.ttf');
  DeleteFile(Dir + 'Assets\Fonts\ResourceHanRoundedSC-Bold.ttf');
  DeleteFile(Dir + 'Assets\Fonts\ResourceHanRounded-OFL.txt');
  DeleteFile(Dir + 'Assets\Search\Unihan-LICENSE.txt');
  RemoveDir(Dir + 'Assets\Fonts');
  RemoveDir(Dir + 'Assets\Search');
  RemoveDir(Dir + 'Assets');
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
  PreviousStartup: String;
begin
  if CurStep <> ssPostInstall then Exit;
  if Legacy then CleanRuntime(ExpandConstant('{app}\'));
  if PreviewStartup then
    if not RegValueExists(HKCU, RunKey, 'YukiDesk') then
      RegWriteStringValue(HKCU, RunKey, 'YukiDesk', ExpandConstant('"{app}\YukiDesk.exe"'));
  if RegQueryStringValue(HKCU, RunKey, 'DesktopBar', PreviousStartup)
    and (CompareText(RemoveQuotes(PreviousStartup), ExpandConstant('{app}\YukiDesk.exe')) = 0) then begin
    if not RegValueExists(HKCU, RunKey, 'YukiDesk') then
      RegWriteStringValue(HKCU, RunKey, 'YukiDesk', ExpandConstant('"{app}\YukiDesk.exe"'));
    if RegValueExists(HKCU, RunKey, 'YukiDesk') then
      RegDeleteValue(HKCU, RunKey, 'DesktopBar');
  end;
  if Preview then
    if not Exec(PreviewDir + '\unins000.exe', '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART', PreviewDir,
      SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
      Log('预览版卸载未完成。');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Value: String;
  Window: HWND;
  I: Integer;
begin
  if CurUninstallStep <> usUninstall then Exit;
  Window := FindYukiWindow('YukiDesk.Native.3', 'YukiDesk');
  if Window <> 0 then begin
    PostMessage(Window, $0010, 0, 0);
    for I := 1 to 60 do begin
      if FindYukiWindow('YukiDesk.Native.3', 'YukiDesk') = 0 then Break;
      Sleep(50);
    end;
  end;
  if RegQueryStringValue(HKCU, RunKey, 'YukiDesk', Value)
    and (CompareText(RemoveQuotes(Value), ExpandConstant('{app}\YukiDesk.exe')) = 0) then
    RegDeleteValue(HKCU, RunKey, 'YukiDesk');
  RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\AppUserModelId\Akiyuki1130.YukiDesk');
end;
