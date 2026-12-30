; Mynux Windows 图形安装向导（Inno Setup 6 模板）
;
; 本脚本由 installer/windows/build_installer.ps1 调用编译。源材料来自打包脚本生成的
; Windows 发布压缩包（.zip），构建脚本先把压缩包解到 ReleaseStage，再由本脚本收集，
; 安装器内部使用的是压缩发布文件，不是手工拼装的目录替代品。
;
; 关键行为：
;   - 可选当前用户 / 所有用户（UAC 仅在所有用户时必要）；
;   - 可选 PATH、examples、tests、docs；
;   - 注册 .mynux 文件关联、开始菜单、卸载信息；
;   - 固定 AppId：同版本升级 / 覆盖修复 / 干净卸载都走同一标识；
;   - PATH 只追加/移除本程序条目，不清空用户原有 PATH；卸载只移除安装器写入的内容，
;     不触碰用户项目目录；
;   - 启动入口 mynux.cmd 自身已带 bin\posix 到 PATH（见安装后的 mynux.cmd）。

#ifndef AppVersion
  #define AppVersion "0.6.0"
#endif
#if AppVersion != "0.6.0"
  #error AppVersion must match the Cargo workspace version 0.6.0
#endif
#ifndef ReleaseStage
  #define ReleaseStage ".work\continuation-installer\win-stage"
#endif

[Setup]
AppId={{8F3C2A11-77B1-4D2E-9C2A-9B1E5D6A7F01}
AppName=Mynux
AppVersion={#AppVersion}
VersionInfoVersion={#AppVersion}.0
VersionInfoProductVersion={#AppVersion}.0
VersionInfoProductName=Mynux
VersionInfoDescription=Mynux {#AppVersion} Setup
AppPublisher=Mynux Project
DefaultDirName={autopf}\Mynux
DefaultGroupName=Mynux
; 默认当前用户安装；安装向导里可切换为所有用户（切换时触发必要的 UAC）。
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
UninstallDisplayName=Mynux {#AppVersion}
UninstallDisplayIcon={app}\mynux.exe
Compression=lzma2
SolidCompression=yes
OutputBaseFilename=Mynux-Setup-{#AppVersion}
CloseApplications=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes
; 不向用户文档目录写任何安装数据；卸载不保留安装器副本以外的残留。
UninstallFilesDir={app}

[Tasks]
Name: "path"; Description: "将 Mynux 加入 PATH 环境变量（仅追加本程序条目）"; GroupDescription: "可选组件:"
Name: "examples"; Description: "安装示例程序 examples"; GroupDescription: "可选组件:"
Name: "tests"; Description: "安装测试用例 tests"; GroupDescription: "可选组件:"
Name: "docs"; Description: "安装主文档 docs"; GroupDescription: "可选组件:"
Name: "assoc"; Description: "关联 .mynux 源码文件"; GroupDescription: "可选组件:"
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "可选组件:"; Flags: unchecked

[Files]
; 主程序与启动入口（必需）
Source: "{#ReleaseStage}\mynux.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ReleaseStage}\mynuxc.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ReleaseStage}\mynux.cmd"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ReleaseStage}\mynux.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ReleaseStage}\mynux.toml"; DestDir: "{app}"; Flags: ignoreversion
; bin（含随附 posix 命令集），启动入口依赖它
Source: "{#ReleaseStage}\bin\*"; DestDir: "{app}\bin"; Flags: recursesubdirs ignoreversion
; app/ 模块源码（g12_modules 等用例依赖 app/utils.mynux）
Source: "{#ReleaseStage}\app\*"; DestDir: "{app}\app"; Flags: recursesubdirs ignoreversion
; 可选组件
Source: "{#ReleaseStage}\examples\*"; DestDir: "{app}\examples"; Tasks: examples; Flags: recursesubdirs
Source: "{#ReleaseStage}\tests\*"; DestDir: "{app}\tests"; Tasks: tests; Flags: recursesubdirs
Source: "{#ReleaseStage}\docs\*"; DestDir: "{app}\docs"; Tasks: docs; Flags: recursesubdirs

[Icons]
Name: "{group}\Mynux"; Filename: "{app}\mynux.cmd"; WorkingDir: "{app}"
Name: "{group}\卸载 Mynux"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Mynux"; Filename: "{app}\mynux.cmd"; WorkingDir: "{app}"; Tasks: desktopicon

[Registry]
; .mynux 文件关联（HKA 自动映射到当前用户 HKCU 或所有用户 HKLM）
Root: HKA; Subkey: "Software\Classes\.mynux"; ValueType: string; ValueName: ""; ValueData: "Mynux.Script"; Tasks: assoc
Root: HKA; Subkey: "Software\Classes\Mynux.Script"; ValueType: string; ValueName: ""; ValueData: "Mynux 源码"; Flags: uninsdeletekey; Tasks: assoc
Root: HKA; Subkey: "Software\Classes\Mynux.Script\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\mynux.exe,0"; Flags: uninsdeletekey; Tasks: assoc
Root: HKA; Subkey: "Software\Classes\Mynux.Script\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\mynux.cmd"" run ""%1"""; Flags: uninsdeletekey; Tasks: assoc

[UninstallDelete]
; 仅清理安装器写入的空目录；用户自己的项目不在 {app} 内，不受影响。
Type: dirifempty; Name: "{app}\examples"
Type: dirifempty; Name: "{app}\tests"
Type: dirifempty; Name: "{app}\docs"

[Code]
const
  WM_SETTINGCHANGE = $001A;

function SendMessageW(hWnd: Integer; Msg: Integer; wParam: Integer; lParam: String): Integer;
  external 'SendMessageW@user32.dll stdcall';

function IsMachineScope: Boolean;
begin
  Result := IsAdminInstallMode();
end;

function PathRoot: Integer;
begin
  if IsMachineScope then
    Result := HKEY_LOCAL_MACHINE
  else
    Result := HKEY_CURRENT_USER;
end;

function PathSubkey: string;
begin
  if IsMachineScope then
    Result := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
  else
    Result := 'Environment';
end;

function ReadInstalledPath: string;
var
  path: string;
begin
  if not RegQueryStringValue(PathRoot, PathSubkey, 'Path', path) then
    path := '';
  Result := path;
end;

function PathHasEntry(list: string; entry: string): Boolean;
var
  parts: TStringList;
  i: Integer;
begin
  parts := TStringList.Create;
  try
    parts.Delimiter := ';';
    parts.StrictDelimiter := True;
    parts.DelimitedText := list;
    for i := 0 to parts.Count - 1 do
      if CompareText(Trim(parts.Strings[i]), entry) = 0 then
      begin
        Result := True;
        Exit;
      end;
    Result := False;
  finally
    parts.Free;
  end;
end;

procedure AddToPath;
var
  current, updated, entry: string;
begin
  entry := ExpandConstant('{app}');
  current := ReadInstalledPath;
  if PathHasEntry(current, entry) then
    Exit;
  if current = '' then
    updated := entry
  else
    updated := current + ';' + entry;
  RegWriteExpandStringValue(PathRoot, PathSubkey, 'Path', updated);
  RegWriteDWordValue(PathRoot, 'Software\Mynux', 'PathAddedByInstaller', 1);
  SendMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, 'Environment');
end;

procedure RemoveFromPath;
var
  current, entry, updated: string;
  parts: TStringList;
  i: Integer;
begin
  entry := ExpandConstant('{app}');
  current := ReadInstalledPath;
  Log('Mynux PATH before removal: ' + current);
  Log('Mynux PATH entry to remove: ' + entry);
  parts := TStringList.Create;
  try
    parts.Delimiter := ';';
    parts.StrictDelimiter := True;
    parts.DelimitedText := current;
    for i := parts.Count - 1 downto 0 do
      if CompareText(Trim(parts.Strings[i]), entry) = 0 then
        parts.Delete(i);
    updated := '';
    for i := 0 to parts.Count - 1 do
      if Trim(parts.Strings[i]) <> '' then
      begin
        if updated <> '' then
          updated := updated + ';';
        updated := updated + Trim(parts.Strings[i]);
      end;
    Log('Mynux PATH after removal: ' + updated);
    RegWriteExpandStringValue(PathRoot, PathSubkey, 'Path', updated);
    SendMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, 'Environment');
  finally
    parts.Free;
  end;
end;

procedure BackupFileAssociation;
var
  previous: string;
  hadPrevious: Cardinal;
begin
  if not IsTaskSelected('assoc') then
    Exit;
  { 修复/升级时保留最早的备份，不把 Mynux.Script 自己记成旧关联。 }
  if RegQueryDWordValue(PathRoot, 'Software\Mynux\FileAssoc', 'HadPreviousProgId', hadPrevious) then
    Exit;
  previous := '';
  hadPrevious := 0;
  if RegQueryStringValue(PathRoot, 'Software\Classes\.mynux', '', previous) and
     (previous <> '') and (CompareText(previous, 'Mynux.Script') <> 0) then
    hadPrevious := 1
  else
    previous := '';
  RegWriteDWordValue(PathRoot, 'Software\Mynux\FileAssoc', 'HadPreviousProgId', hadPrevious);
  RegWriteStringValue(PathRoot, 'Software\Mynux\FileAssoc', 'PreviousProgId', previous);
end;

procedure RestoreFileAssociation;
var
  previous: string;
  hadPrevious: Cardinal;
begin
  if not RegQueryDWordValue(PathRoot, 'Software\Mynux\FileAssoc', 'HadPreviousProgId', hadPrevious) then
    Exit;
  if hadPrevious <> 0 then
  begin
    if RegQueryStringValue(PathRoot, 'Software\Mynux\FileAssoc', 'PreviousProgId', previous) then
      RegWriteStringValue(PathRoot, 'Software\Classes\.mynux', '', previous);
  end
  else
    RegDeleteValue(PathRoot, 'Software\Classes\.mynux', '');
  RegDeleteValue(PathRoot, 'Software\Mynux\FileAssoc', 'HadPreviousProgId');
  RegDeleteValue(PathRoot, 'Software\Mynux\FileAssoc', 'PreviousProgId');
  RegDeleteKeyIncludingSubkeys(PathRoot, 'Software\Mynux\FileAssoc');
end;

procedure RemoveOwnedPathEntry;
var
  owned: Cardinal;
begin
  Log('Mynux RemoveOwnedPathEntry called');
  if RegQueryDWordValue(PathRoot, 'Software\Mynux', 'PathAddedByInstaller', owned) and
     (owned <> 0) then
  begin
    RemoveFromPath;
    RegDeleteValue(PathRoot, 'Software\Mynux', 'PathAddedByInstaller');
  end;
end;

function UninstallOldScope(rootKey: Integer; newVersion: string): string;
var
  keyName, oldVersion, installLocation, uninstallCommand, uninstaller: string;
  resultCode, quoteEnd, waitCount: Integer;
begin
  Result := '';
  keyName := 'Software\Microsoft\Windows\CurrentVersion\Uninstall\' +
    '{8F3C2A11-77B1-4D2E-9C2A-9B1E5D6A7F01}_is1';
  if not RegQueryStringValue(rootKey, keyName, 'DisplayVersion', oldVersion) then
    Exit;
  if oldVersion = newVersion then
    Exit;
  uninstaller := '';
  if RegQueryStringValue(rootKey, keyName, 'UninstallString', uninstallCommand) then
  begin
    uninstaller := uninstallCommand;
    if (Length(uninstaller) > 0) and (uninstaller[1] = '"') then
    begin
      quoteEnd := Pos('"', Copy(uninstaller, 2, Length(uninstaller) - 1));
      if quoteEnd > 0 then
        uninstaller := Copy(uninstaller, 2, quoteEnd - 1);
    end;
  end;
  if (uninstaller = '') and
     RegQueryStringValue(rootKey, keyName, 'InstallLocation', installLocation) then
    uninstaller := AddBackslash(installLocation) + 'unins000.exe';
  if uninstaller = '' then
  begin
    Result := '检测到 Mynux ' + oldVersion + '，但无法确定旧卸载程序，升级已停止。';
    Exit;
  end;
  if not FileExists(uninstaller) then
  begin
    Result := '检测到 Mynux ' + oldVersion + '，但旧卸载程序不存在：' + uninstaller;
    Exit;
  end;
  if not Exec(uninstaller, '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART', '',
              SW_HIDE, ewWaitUntilTerminated, resultCode) or (resultCode <> 0) then
  begin
    Result := '卸载旧版本 Mynux ' + oldVersion + ' 失败，退出码 ' + IntToStr(resultCode) + '。';
    Exit;
  end;
  { Inno 卸载有第二阶段；等旧卸载器自删除，避免 PATH/关联所有权发生竞态。 }
  waitCount := 0;
  while FileExists(uninstaller) and (waitCount < 300) do
  begin
    Sleep(100);
    waitCount := waitCount + 1;
  end;
  if FileExists(uninstaller) then
    Result := '旧版本 Mynux ' + oldVersion + ' 的卸载程序未在 30 秒内结束清理，升级已停止。';
end;

function PrepareToInstall(var needsRestart: Boolean): string;
begin
  Result := UninstallOldScope(HKEY_CURRENT_USER, '{#AppVersion}');
  if Result <> '' then
    Exit;
  Result := UninstallOldScope(HKEY_LOCAL_MACHINE, '{#AppVersion}');
end;

procedure CurStepChanged(curStep: TSetupStep);
begin
  if curStep = ssInstall then
    BackupFileAssociation;
  if curStep = ssPostInstall then
    if IsTaskSelected('path') then
      AddToPath;
end;

procedure CurUninstallStepChanged(curUninstallStep: TUninstallStep);
begin
  if curUninstallStep = usPostUninstall then
  begin
    RemoveOwnedPathEntry;
    RestoreFileAssociation;
  end;
end;
