; Built by package.ps1 on GitHub Actions, which passes Version, Stage and Output.
; Installs for the current user, in the same place and layout as install.ps1.
; The doubled quotes stay doubled, as the quoted parameters below need them.
#define Args 'run --config ""{app}\config\config.toml""'

[Setup]
AppId={{77C24996-ABF8-4639-9A69-09FC121E5CBC}
AppName=Loopdeck
AppVersion={#Version}
AppVerName=Loopdeck {#Version}
AppPublisher=Loopdeck contributors
AppPublisherURL=https://github.com/mcc1/Loopdeck
VersionInfoVersion={#Version}.0
DefaultDirName={%USERPROFILE}\Loopdeck
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=no
SolidCompression=yes
WizardStyle=modern
UninstallDisplayName=Loopdeck
UninstallDisplayIcon={app}\bin\Loopdeck.exe
OutputDir={#Output}
OutputBaseFilename=loopdeck-{#Version}-windows-x64-setup

[Tasks]
Name: autostart; Description: "Start Loopdeck when I sign in to Windows"

[InstallDelete]
; Without the task an earlier sign-in shortcut goes away.
Type: files; Name: "{userstartup}\Loopdeck.lnk"
; Program names before 0.2.0.
Type: files; Name: "{app}\bin\loopdeck-background.exe"
Type: files; Name: "{app}\bin\loopdeck-daemon.exe"
Type: files; Name: "{app}\bin\loopdeck-plugin-clock.exe"
Type: files; Name: "{app}\bin\loopdeck-plugin-tasks.exe"
Type: files; Name: "{app}\bin\loopdeck-plugin-mixer.exe"
Type: files; Name: "{app}\bin\loopdeck-plugin-clipboard.exe"
Type: files; Name: "{app}\bin\loopdeck-plugin-appbridge.exe"

[Files]
Source: "{#Stage}\*"; Excludes: "\config"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs
; The user's own config is never changed or removed.
Source: "{#Stage}\config\*"; DestDir: "{app}\config"; Check: IsFirstInstall; Flags: onlyifdoesntexist uninsneveruninstall recursesubdirs

[Icons]
Name: "{userprograms}\Loopdeck"; Filename: "{app}\bin\Loopdeck.exe"; Parameters: "{#Args}"; WorkingDir: "{app}"
Name: "{userprograms}\Loopdeck Settings"; Filename: "{app}\bin\loopdeck-settings.exe"; WorkingDir: "{app}"
Name: "{userstartup}\Loopdeck"; Filename: "{app}\bin\Loopdeck.exe"; Parameters: "{#Args}"; WorkingDir: "{app}"; Tasks: autostart

[Run]
Filename: "{app}\bin\Loopdeck.exe"; Parameters: "{#Args}"; WorkingDir: "{app}"; Description: "Start Loopdeck now"; Flags: postinstall nowait

[Code]
const
  WM_COMMAND = $0111;
  TRAY_EXIT = 4; { EXIT in crates/loopdeck-daemon/src/tray.rs }

var
  FirstInstall: Boolean;

function IsFirstInstall: Boolean;
begin
  Result := FirstInstall;
end;

{ Windows locks a program file while it runs. }
function ProgramsRunning: Boolean;
var
  Entry: TFindRec;
  Bin: String;
begin
  Result := False;
  Bin := ExpandConstant('{app}\bin\');
  if FindFirst(Bin + '*.exe', Entry) then
  try
    repeat
      try
        TFileStream.Create(Bin + Entry.Name, fmOpenReadWrite or fmShareExclusive).Free;
      except
        Result := True;
      end;
    until Result or not FindNext(Entry);
  finally
    FindClose(Entry);
  end;
end;

{ Chooses "Exit Loopdeck" in the tray menu, so the device is closed properly. }
function StopLoopdeck: Boolean;
var
  Tries: Integer;
  Tray: HWND;
begin
  Tries := 0;
  while ProgramsRunning and (Tries < 60) do begin
    if Tries mod 20 = 0 then begin
      Tray := FindWindowByClassName('LoopdeckTray');
      if Tray <> 0 then
        PostMessage(Tray, WM_COMMAND, TRAY_EXIT, 0);
    end;
    Sleep(250);
    Tries := Tries + 1;
  end;
  Result := not ProgramsRunning;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  FirstInstall := not FileExists(ExpandConstant('{app}\config\config.toml'));
  if not StopLoopdeck then
    Result := 'Loopdeck is still running. Close its settings window, right-click its tray icon and choose Exit Loopdeck, then try again.';
end;

function InitializeUninstall: Boolean;
begin
  Result := StopLoopdeck;
  if not Result then
    SuppressibleMsgBox('Loopdeck is still running. Close its settings window, right-click its tray icon and choose Exit Loopdeck, then try again.', mbError, MB_OK, IDOK);
end;
