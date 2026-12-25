#ifndef AppVersion
  #error Supply AppVersion from the Cargo workspace
#endif
#ifndef ReleaseExe
  #error Supply the checked release executable path
#endif
#ifndef ChineseMessages
  #error Supply the path to ChineseSimplified.isl
#endif

[Setup]
AppId=SAPLoginManager.GPUI
AppName=SAP 登录管理器
AppVersion={#AppVersion}
AppMutex=Local\SAP Login Manager.SingleInstance
DefaultDirName={autopf}\SAPLoginManager
DisableDirPage=no
DefaultGroupName=SAP 登录管理器
DisableProgramGroupPage=yes
PrivilegesRequired=admin
PrivilegesRequiredOverridesAllowed=dialog
UsePreviousPrivileges=no
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
SetupIconFile=..\app\icons\login-manager-v2.ico
UninstallDisplayIcon={app}\sap-login-manager-gpui.exe
OutputBaseFilename=SAPLoginManager-{#AppVersion}-x64-Setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "chinesesimplified"; MessagesFile: "{#ChineseMessages}"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
chinesesimplified.OpenManager=启动 SAP 登录管理器
english.OpenManager=Launch SAP Login Manager
chinesesimplified.PortableDataFound=此目录中已有便携版的数据。请选择另一个程序安装目录。
english.PortableDataFound=This folder contains portable app data. Choose a different installation folder.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#ReleaseExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "installed.flag"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "使用说明.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "example.sapconfig"; DestDir: "{app}\examples"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\SAP 登录管理器"; Filename: "{app}\sap-login-manager-gpui.exe"
Name: "{autodesktop}\SAP 登录管理器"; Filename: "{app}\sap-login-manager-gpui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\sap-login-manager-gpui.exe"; Description: "{cm:OpenManager}"; Flags: nowait postinstall skipifsilent unchecked

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if DirExists(ExpandConstant('{app}\data')) and not FileExists(ExpandConstant('{app}\installed.flag')) then
    Result := CustomMessage('PortableDataFound');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  RunValue, AppPath: String;
begin
  if CurUninstallStep <> usUninstall then
    Exit;
  AppPath := ExpandConstant('{app}\sap-login-manager-gpui.exe');
  if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'SAPLoginManager', RunValue) then
    if (CompareText(RunValue, AppPath) = 0) or (CompareText(RunValue, '"' + AppPath + '"') = 0) then
      RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'SAPLoginManager');
end;
