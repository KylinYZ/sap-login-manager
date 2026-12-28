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
CloseApplications=yes
CloseApplicationsFilterExcludes=sap-login-manager-gpui.exe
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
chinesesimplified.UpgradeExitManual=请从窗口或系统托盘退出 SAP 登录管理器，再重新运行安装程序。
english.UpgradeExitManual=Exit SAP Login Manager from its window or the system tray, then run Setup again.
chinesesimplified.UpgradeExitCancelled=SAP 登录管理器已取消退出。请处理未保存的修改，退出登录管理器后重新运行安装程序。
english.UpgradeExitCancelled=SAP Login Manager cancelled the exit. Save or discard your changes, exit the application, and run Setup again.
chinesesimplified.UpgradeExitTimeout=等待 SAP 登录管理器退出超时。请切回登录管理器处理提示或从系统托盘退出，然后重新运行安装程序。
english.UpgradeExitTimeout=SAP Login Manager did not exit in time. Respond to any prompt or exit it from the system tray, then run Setup again.
chinesesimplified.UpgradeExitBusy=另一安装程序正在等待 SAP 登录管理器退出。请完成或关闭该安装程序后重试。
english.UpgradeExitBusy=Another installer is waiting for SAP Login Manager to exit. Finish or close that installer and try again.
chinesesimplified.UpgradeExitWaiting=正在等待 SAP 登录管理器退出
english.UpgradeExitWaiting=Waiting for SAP Login Manager to exit
chinesesimplified.UpgradeExitWaitingDetails=如果登录管理器提示有未保存的修改，请切换过去处理。最多等待 30 秒。
english.UpgradeExitWaitingDetails=Respond to any unsaved changes prompt in SAP Login Manager. Setup will wait up to 30 seconds.
chinesesimplified.UpgradeExitStop=取消等待
english.UpgradeExitStop=Cancel wait
chinesesimplified.UpgradeExitStopped=已取消等待，安装尚未开始。请退出 SAP 登录管理器后重新运行安装程序。
english.UpgradeExitStopped=You cancelled the wait before installation started. Exit SAP Login Manager, then run Setup again.
chinesesimplified.UninstallAppRunning=SAP 登录管理器正在运行。请从窗口或系统托盘退出后重新运行卸载程序。
english.UninstallAppRunning=SAP Login Manager is running. Exit it from the window or system tray, then run Uninstall again.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#ReleaseExe}"; DestDir: "{app}"; Flags: ignoreversion; BeforeInstall: CheckApplicationStillClosed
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
const
  AppInstanceMutex = 'Local\SAP Login Manager.SingleInstance';
  UpgradeSetupMutex = 'Local\SAP Login Manager.UpgradeExit.Setup.v1';
  UpgradeExitEvent = 'Local\SAP Login Manager.UpgradeExit.v1';
  EventModifyAndSynchronize = $00100002;
  AlreadyExistsError = 183;
  WaitSignaled = 0;
  WaitNonsignaled = 258;
  ExitTimeoutMs = 30000;
  PollIntervalMs = 100;

var
  UpgradeExitHandle, UpgradeSetupHandle: THandle;
  ExitWaitPage: TOutputProgressWizardPage;
  ExitWaitCancelled: Boolean;

function OpenEvent(DesiredAccess: Cardinal; Inherit: LongBool; Name: String): THandle;
  external 'OpenEventW@kernel32.dll stdcall';
function CreateMutex(Attributes: Cardinal; InitialOwner: LongBool; Name: String): THandle;
  external 'CreateMutexW@kernel32.dll stdcall';
function SetEvent(Handle: THandle): LongBool;
  external 'SetEvent@kernel32.dll stdcall';
function ResetEvent(Handle: THandle): LongBool;
  external 'ResetEvent@kernel32.dll stdcall';
function WaitForSingleObject(Handle: THandle; TimeoutMs: Cardinal): Cardinal;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): LongBool;
  external 'CloseHandle@kernel32.dll stdcall';
function GetTickCount64(): Int64;
  external 'GetTickCount64@kernel32.dll stdcall';

procedure CloseUpgradeEvent(CancelRequest: Boolean);
begin
  if UpgradeExitHandle <> 0 then
  begin
    if CancelRequest then
      ResetEvent(UpgradeExitHandle);
    CloseHandle(UpgradeExitHandle);
    UpgradeExitHandle := 0;
  end;
end;

procedure ReleaseUpgradeSetup();
begin
  if UpgradeSetupHandle <> 0 then
  begin
    CloseHandle(UpgradeSetupHandle);
    UpgradeSetupHandle := 0;
  end;
end;

procedure CancelExitWait(Sender: TObject);
begin
  ExitWaitCancelled := True;
end;

procedure InitializeWizard();
var
  CancelWaitButton: TNewButton;
begin
  if WizardSilent then
    Exit;
  ExitWaitPage := CreateOutputProgressPage(CustomMessage('UpgradeExitWaiting'), '');
  CancelWaitButton := TNewButton.Create(ExitWaitPage.Surface);
  CancelWaitButton.Parent := ExitWaitPage.Surface;
  CancelWaitButton.Caption := CustomMessage('UpgradeExitStop');
  CancelWaitButton.Width := ScaleX(120);
  CancelWaitButton.Height := ScaleY(24);
  CancelWaitButton.Left := ExitWaitPage.SurfaceWidth - CancelWaitButton.Width;
  CancelWaitButton.Top := ExitWaitPage.SurfaceHeight - CancelWaitButton.Height;
  CancelWaitButton.OnClick := @CancelExitWait;
end;

function RequestApplicationExit(): String;
var
  OpenError, WaitResult: Cardinal;
  StartTime, Elapsed: Int64;
  ApplicationExited: Boolean;
begin
  Result := '';
  ApplicationExited := False;
  UpgradeSetupHandle := CreateMutex(0, False, UpgradeSetupMutex);
  OpenError := DLLGetLastError;
  try
    if OpenError = AlreadyExistsError then
    begin
      Result := CustomMessage('UpgradeExitBusy');
      Exit;
    end;
    if UpgradeSetupHandle = 0 then
    begin
      Result := CustomMessage('UpgradeExitManual');
      Exit;
    end;
    if not CheckForMutexes(AppInstanceMutex) then
    begin
      ApplicationExited := True;
      Exit;
    end;

    UpgradeExitHandle := OpenEvent(EventModifyAndSynchronize, False, UpgradeExitEvent);
    if UpgradeExitHandle = 0 then
    begin
      { Earlier releases do not expose the event. The process may also have quit just now. }
      ApplicationExited := not CheckForMutexes(AppInstanceMutex);
      if not ApplicationExited then
        Result := CustomMessage('UpgradeExitManual');
      Exit;
    end;
    if not SetEvent(UpgradeExitHandle) then
    begin
      Result := CustomMessage('UpgradeExitManual');
      Exit;
    end;

    StartTime := GetTickCount64();
    ExitWaitCancelled := False;
    if Assigned(ExitWaitPage) then
    begin
      ExitWaitPage.SetText(CustomMessage('UpgradeExitWaitingDetails'), '');
      ExitWaitPage.SetProgress(0, ExitTimeoutMs);
      ExitWaitPage.Show;
    end;
    while CheckForMutexes(AppInstanceMutex) do
    begin
      WaitResult := WaitForSingleObject(UpgradeExitHandle, 0);
      if WaitResult = WaitNonsignaled then
      begin
        { The application answers a declined request by resetting its manual-reset event. }
        ApplicationExited := not CheckForMutexes(AppInstanceMutex);
        if not ApplicationExited then
          Result := CustomMessage('UpgradeExitCancelled');
        Exit;
      end;
      if WaitResult <> WaitSignaled then
      begin
        Result := CustomMessage('UpgradeExitManual');
        Exit;
      end;
      Elapsed := GetTickCount64() - StartTime;
      if Elapsed >= ExitTimeoutMs then
      begin
        Result := CustomMessage('UpgradeExitTimeout');
        Exit;
      end;
      if Assigned(ExitWaitPage) then
      begin
        ExitWaitPage.SetProgress(Integer(Elapsed), ExitTimeoutMs);
        if ExitWaitCancelled then
        begin
          Result := CustomMessage('UpgradeExitStopped');
          Exit;
        end;
      end;
      Sleep(PollIntervalMs);
    end;
    ApplicationExited := True;
  finally
    CloseUpgradeEvent(not ApplicationExited);
    if not ApplicationExited then
      ReleaseUpgradeSetup();
    if Assigned(ExitWaitPage) then
      ExitWaitPage.Hide;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if DirExists(ExpandConstant('{app}\data')) and not FileExists(ExpandConstant('{app}\installed.flag')) then
  begin
    Result := CustomMessage('PortableDataFound');
    Exit;
  end;
  Result := RequestApplicationExit();
end;

procedure DeinitializeSetup();
begin
  CloseUpgradeEvent(True);
  ReleaseUpgradeSetup();
end;

procedure CheckApplicationStillClosed();
begin
  { Older releases do not check the Setup marker on launch. }
  if CheckForMutexes(AppInstanceMutex) then
    RaiseException(CustomMessage('UpgradeExitManual'));
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    ReleaseUpgradeSetup();
end;

function InitializeUninstall(): Boolean;
begin
  Result := not CheckForMutexes(AppInstanceMutex);
  if not Result then
    SuppressibleMsgBox(CustomMessage('UninstallAppRunning'), mbError, MB_OK, IDOK);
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
