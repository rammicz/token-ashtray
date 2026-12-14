; Inno Setup 6.5.4. The application and setup code are MIT-licensed; the unmodified
; installer engine retains its upstream copyright and About information.
#if Ver != EncodeVer(6, 5, 4)
  #error Use the reviewed Inno Setup 6.5.4 compiler
#endif
#ifndef PackageDir
  #error PackageDir must name the validated package staging directory
#endif
#ifndef AppVersion
  #error AppVersion is required
#endif

[Setup]
AppId={{78FA49B8-BA85-4D80-97DC-C1C1A75F1FE7}
AppName=Token Ashtray
AppVersion={#AppVersion}
AppPublisher=rammi
DefaultDirName={localappdata}\Programs\Token Ashtray
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000
DisableProgramGroupPage=yes
DisableDirPage=auto
UsePreviousAppDir=yes
UninstallDisplayIcon={app}\token-ashtray.exe
UninstallFilesDir={app}\.setup
OutputBaseFilename=Token-Ashtray-Setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=no
RestartApplications=no
SetupLogging=yes

[Files]
Source: "{#PackageDir}\token-ashtray.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\.token-ashtray-install"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\.token-ashtray-setup"; DestDir: "{app}\.setup"; Flags: ignoreversion
Source: "{#PackageDir}\install-windows.ps1"; DestDir: "{app}\.setup"; Flags: ignoreversion
Source: "{#PackageDir}\LICENSE"; DestDir: "{app}\.setup"; Flags: ignoreversion
Source: "{#PackageDir}\THIRD-PARTY.md"; DestDir: "{app}\.setup"; Flags: ignoreversion
Source: "{#PackageDir}\LICENSE-REVIEW.md"; DestDir: "{app}\.setup"; Flags: ignoreversion
Source: "{#PackageDir}\INNO-LICENSE.txt"; DestDir: "{app}\.setup"; Flags: ignoreversion
Source: "{#PackageDir}\RELEASE-METRICS.json"; DestDir: "{app}\.setup"; Flags: ignoreversion
Source: "{#PackageDir}\INSTALL-WINDOWS.md"; DestDir: "{app}\.setup"; Flags: ignoreversion

[Icons]
; The helper validates and removes this exact shortcut on uninstall; Inno's
; unconditional shortcut deletion would remove a later unrelated replacement.
Name: "{userprograms}\Token Ashtray"; Filename: "{app}\token-ashtray.exe"; WorkingDir: "{app}"; Comment: "Token Ashtray per-user launcher"; Flags: uninsneveruninstall

[Run]
Filename: "{app}\token-ashtray.exe"; WorkingDir: "{app}"; Flags: nowait; Check: ShouldLaunchApp

[Code]
const
  // The app's instance guard (src/platform/instance.rs). It exists while the
  // tray host or any of its board processes runs.
  AppGuard = 'Local\TokenAshtray-{78FA49B8-BA85-4D80-97DC-C1C1A75F1FE7}';
  // The app's updater passes /WAITAPP and starts setup just before it exits.
  WaitAppSwitch = '/WAITAPP';
  // Passed with /WAITAPP for an explicit "Update & restart" so setup relaunches the app.
  LaunchAppSwitch = '/LAUNCHAPP';
  AppExitTimeoutSeconds = 60;
  // Held while a setup runs. A second setup started meanwhile, for example
  // by another Quit while the first one waits, changes nothing.
  SetupGuard = 'Local\TokenAshtraySetup-{78FA49B8-BA85-4D80-97DC-C1C1A75F1FE7}';
  ERROR_ALREADY_EXISTS = 183;
  // Beside its log, a refused setup leaves this marker, so the app does not
  // count that start as a failed attempt (src/updates/store.rs).
  RefusedExtension = '.refused';
  INVALID_HANDLE_VALUE = $FFFFFFFF;
  GENERIC_WRITE = $40000000;
  OPEN_EXISTING = 3;

var
  // Kept open until setup exits, which releases the guard.
  SetupGuardHandle: Cardinal;
  // Set when the installation finished; [Run] then starts the app.
  InstallFinished: Boolean;
  // Set once the app was started after an unfinished "Update & restart".
  AppRelaunched: Boolean;

function GetFileAttributes(FileName: String): Cardinal;
  external 'GetFileAttributesW@kernel32.dll stdcall';

function CreateMutexW(Attributes: Cardinal; InitialOwner: Integer; Name: String): Cardinal;
  external 'CreateMutexW@kernel32.dll stdcall';

function CreateFileW(FileName: String; DesiredAccess, ShareMode,
  SecurityAttributes, CreationDisposition, FlagsAndAttributes,
  TemplateFile: Cardinal): Cardinal;
  external 'CreateFileW@kernel32.dll stdcall';

function CloseHandle(Handle: Cardinal): Integer;
  external 'CloseHandle@kernel32.dll stdcall';

function HasSwitch(Switch: String): Boolean;
var
  Index: Integer;
begin
  Result := False;
  for Index := 1 to ParamCount do
    if CompareText(ParamStr(Index), Switch) = 0 then
      Result := True;
end;

function ShouldLaunchApp: Boolean;
begin
  Result := HasSwitch(LaunchAppSwitch);
end;

// Marks this start as refused, next to the log the app asked for.
procedure MarkRefused;
var
  LogFile: String;
begin
  LogFile := ExpandConstant('{param:LOG|}');
  // Whether or not Inno kept the quotes of /LOG="...", drop them.
  StringChangeEx(LogFile, '"', '', True);
  if LogFile <> '' then
    SaveStringToFile(ChangeFileExt(LogFile, RefusedExtension),
      'Another Token Ashtray setup was running.', False);
end;

// After an "Update & restart" (/LAUNCHAPP) that did not install, starts the
// installed app again, so the user is not left without it. A finished
// install starts it through [Run] instead, and a plain /WAITAPP Quit never
// starts it. A launch while the old app is still exiting waits for its
// instance guard.
procedure RelaunchIncompleteUpdate;
var
  AppDir: String;
  ResultCode: Integer;
begin
  if InstallFinished or AppRelaunched or not ShouldLaunchApp then
    Exit;
  AppRelaunched := True;
  // {app} is not known yet when setup is refused, so use the app's /DIR.
  AppDir := ExpandConstant('{param:DIR|}');
  StringChangeEx(AppDir, '"', '', True);
  if (AppDir <> '') and FileExists(AddBackslash(AppDir) + 'token-ashtray.exe') then
    if not Exec(AddBackslash(AppDir) + 'token-ashtray.exe', '', AppDir, SW_SHOWNORMAL,
        ewNoWait, ResultCode) then
      Log('Could not start Token Ashtray again: ' + SysErrorMessage(ResultCode));
end;

// Creates the setup guard, or learns that it exists, in one Windows call, so
// two setups started at the same moment cannot both continue.
function InitializeSetup: Boolean;
begin
  SetupGuardHandle := CreateMutexW(0, 0, SetupGuard);
  if SetupGuardHandle = 0 then begin
    Result := False;
    SuppressibleMsgBox('Token Ashtray setup could not start. Nothing was changed.',
      mbError, MB_OK, IDOK);
  end else if DLLGetLastError = ERROR_ALREADY_EXISTS then begin
    Result := False;
    MarkRefused;
    SuppressibleMsgBox('Token Ashtray setup is already running. Nothing was changed.',
      mbError, MB_OK, IDOK);
  end else
    Result := True;
  if not Result then
    RelaunchIncompleteUpdate;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    InstallFinished := True;
end;

// Runs however setup ends, including after a refusal, a cancel or a failure.
procedure DeinitializeSetup;
begin
  RelaunchIncompleteUpdate;
end;

// Returns True when token-ashtray.exe in Directory exists as an ordinary file
// and cannot yet be opened exclusively for writing (e.g. a tray or UI child
// process still holds the image open).
function IsInstalledAppLocked(Directory: String): Boolean;
var
  ExePath: String;
  Attributes: Cardinal;
  Handle: Cardinal;
begin
  Result := False;
  ExePath := AddBackslash(Directory) + 'token-ashtray.exe';
  Attributes := GetFileAttributes(ExePath);
  if (Attributes = $FFFFFFFF) or ((Attributes and $410) <> 0) then
    Exit;
  Handle := CreateFileW(ExePath, GENERIC_WRITE, 0, 0, OPEN_EXISTING,
    FILE_ATTRIBUTE_NORMAL, 0);
  if Handle <> INVALID_HANDLE_VALUE then
    CloseHandle(Handle)
  else
    Result := True;
end;

// With /WAITAPP, wait until every app process has exited and released the
// installed executable, so no file is in use. If the app is still running at
// the timeout, nothing is changed.
function WaitForAppExit: String;
var
  Tenths: Integer;
  AppDir: String;
begin
  Result := '';
  if not HasSwitch(WaitAppSwitch) then
    Exit;
  AppDir := RemoveBackslashUnlessRoot(ExpandConstant('{app}'));
  Tenths := 0;
  while CheckForMutexes(AppGuard) and (Tenths < AppExitTimeoutSeconds * 10) do begin
    Sleep(100);
    Tenths := Tenths + 1;
  end;
  while IsInstalledAppLocked(AppDir) and (Tenths < AppExitTimeoutSeconds * 10) do begin
    Sleep(100);
    Tenths := Tenths + 1;
  end;
  if CheckForMutexes(AppGuard) or IsInstalledAppLocked(AppDir) then
    Result := 'Token Ashtray is still running after ' + IntToStr(AppExitTimeoutSeconds) +
      ' seconds. Nothing was changed.'
  else
    Log('Token Ashtray has exited after ' + IntToStr(Tenths * 100) + ' ms.');
end;

function SetupResourcesError: String;
var
  Directory: String;
  Attributes: Cardinal;
  Marker: AnsiString;
  FindRec: TFindRec;
begin
  Result := '';
  Directory := ExpandConstant('{app}\.setup');
  Attributes := GetFileAttributes(Directory);
  if Attributes = $FFFFFFFF then
    Exit;
  if (Attributes and $410) <> $10 then begin
    Result := 'Setup resources must be an ordinary directory: ' + Directory;
    Exit;
  end;
  if not LoadStringFromFile(Directory + '\.token-ashtray-setup', Marker) or
      (Marker <> 'Token Ashtray graphical setup resources' + #10) then begin
    Result := 'Setup resources belong to another installation: ' + Directory;
    Exit;
  end;
  if FindFirst(Directory + '\*', FindRec) then begin
    try
      repeat
        if (FindRec.Name <> '.') and (FindRec.Name <> '..') and
            ((FindRec.Attributes and $410) <> 0) then begin
          Result := 'Setup resources contain a directory or link: ' + Directory + '\' + FindRec.Name;
          Exit;
        end;
      until not FindNext(FindRec);
    finally
      FindClose(FindRec);
    end;
  end;
end;

function RunHelper(Script, Action: String; ValidateOnly: Boolean): String;
var
  Parameters: String;
  ExitCode, Index: Integer;
  Output: TExecOutput;
begin
  Parameters := '-NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File ' +
    AddQuotes(Script) + ' -Action ' + Action + ' -InstallDir ' + AddQuotes(ExpandConstant('{app}'));
  if ValidateOnly then
    Parameters := Parameters + ' -ValidateOnly';
  Result := '';
  if not ExecAndCaptureOutput(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
      Parameters, '', SW_HIDE, ewWaitUntilTerminated, ExitCode, Output) then begin
    Result := 'Could not run the installation checks. Windows error: ' + IntToStr(ExitCode);
    Exit;
  end;
  for Index := 0 to GetArrayLength(Output.StdOut) - 1 do
    Log(Output.StdOut[Index]);
  for Index := 0 to GetArrayLength(Output.StdErr) - 1 do begin
    Log(Output.StdErr[Index]);
    Result := Result + Output.StdErr[Index] + #13#10;
  end;
  if (ExitCode = 0) and not Output.Error then
    Result := ''
  else if Result = '' then
    Result := 'Installation checks failed (exit ' + IntToStr(ExitCode) + '). No further changes were made.';
end;

// Native read-only install preflight matching install-windows.ps1 -ValidateOnly.
// Runs directly in Inno Setup without spawning powershell.exe on a temp script,
// avoiding Windows Defender/AMSI startup stalls during silent updates.
function ValidateInstallPreflight: String;
var
  Directory, MarkerPath, TargetExe, ShortcutPath: String;
  Attributes, MarkerAttr, ExeAttr, ShortcutAttr: Cardinal;
  Marker: AnsiString;
  FindRec: TFindRec;
  Shell, Shortcut: Variant;
  RawTarget, ShortcutTarget, ShortcutDesc, ShortcutArgs: String;
  RunValue, ExpectedRun: String;
begin
  Result := '';
  Directory := RemoveBackslashUnlessRoot(ExpandFileName(ExpandConstant('{app}')));
  Attributes := GetFileAttributes(Directory);
  if Attributes <> $FFFFFFFF then begin
    if (Attributes and $410) <> $10 then begin
      Result := 'Expected an ordinary installation directory: ' + Directory;
      Exit;
    end;
    MarkerPath := AddBackslash(Directory) + '.token-ashtray-install';
    MarkerAttr := GetFileAttributes(MarkerPath);
    if MarkerAttr <> $FFFFFFFF then begin
      if (MarkerAttr and $410) <> 0 then begin
        Result := 'Expected an ordinary file: ' + MarkerPath;
        Exit;
      end;
      if not LoadStringFromFile(MarkerPath, Marker) or
          (Marker <> 'Token Ashtray per-user installation' + #10) then begin
        Result := 'Installation marker is unrelated: ' + MarkerPath;
        Exit;
      end;
    end else if FindFirst(AddBackslash(Directory) + '*', FindRec) then begin
      try
        repeat
          if (FindRec.Name <> '.') and (FindRec.Name <> '..') then begin
            Result := 'Installation directory contains unrelated files: ' + Directory;
            Exit;
          end;
        until not FindNext(FindRec);
      finally
        FindClose(FindRec);
      end;
    end;
  end;

  TargetExe := AddBackslash(Directory) + 'token-ashtray.exe';
  ExeAttr := GetFileAttributes(TargetExe);
  if ExeAttr <> $FFFFFFFF then begin
    if (ExeAttr and $410) <> 0 then begin
      Result := 'Expected an ordinary file: ' + TargetExe;
      Exit;
    end;
    if IsInstalledAppLocked(Directory) then begin
      Result := 'Token Ashtray is running. Quit it from its tray menu, then run setup again. Nothing was changed.';
      Exit;
    end;
  end;

  ShortcutPath := ExpandConstant('{userprograms}\Token Ashtray.lnk');
  ShortcutAttr := GetFileAttributes(ShortcutPath);
  if ShortcutAttr <> $FFFFFFFF then begin
    if (ShortcutAttr and $410) <> 0 then begin
      Result := 'Expected an ordinary file: ' + ShortcutPath;
      Exit;
    end;
    try
      Shell := CreateOleObject('WScript.Shell');
      Shortcut := Shell.CreateShortcut(ShortcutPath);
      RawTarget := Shortcut.TargetPath;
      ShortcutDesc := Shortcut.Description;
      ShortcutArgs := Shortcut.Arguments;
    except
      Result := 'Unrelated or stale Start menu shortcut at ' + ShortcutPath + '; resolve it before setup.';
      Exit;
    end;
    if RawTarget = '' then
      ShortcutTarget := ''
    else
      ShortcutTarget := RemoveBackslashUnlessRoot(ExpandFileName(RawTarget));
    if (ShortcutDesc <> 'Token Ashtray per-user launcher') or
        (CompareText(ShortcutTarget, TargetExe) <> 0) or
        (ShortcutArgs <> '') then begin
      Result := 'Unrelated or stale Start menu shortcut at ' + ShortcutPath + '; resolve it before setup.';
      Exit;
    end;
  end;

  if RegValueExists(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Token Ashtray') then begin
    ExpectedRun := '"' + TargetExe + '" --autostart';
    if not RegQueryStringValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run',
        'Token Ashtray', RunValue) or (Trim(RunValue) <> ExpectedRun) then begin
      Result := 'Unrelated or stale Run value ''Token Ashtray''; resolve it before setup.';
      Exit;
    end;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := WaitForAppExit;
  if Result <> '' then
    Exit;
  Result := SetupResourcesError;
  if Result <> '' then
    Exit;
  Result := ValidateInstallPreflight;
end;

function InitializeUninstall: Boolean;
var
  Error: String;
begin
  Error := SetupResourcesError;
  if Error = '' then
    Error := RunHelper(ExpandConstant('{app}\.setup\install-windows.ps1'), 'Uninstall', True);
  Result := Error = '';
  if not Result then
    SuppressibleMsgBox(Error, mbError, MB_OK, IDOK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Error: String;
begin
  if CurUninstallStep = usUninstall then begin
    // Run only after the user's uninstall confirmation. A refusal here is a
    // fatal Inno event, before PerformUninstall removes files or registration.
    Error := RunHelper(ExpandConstant('{app}\.setup\install-windows.ps1'), 'Uninstall', False);
    if Error <> '' then
      RaiseException(Error);
  end;
end;
