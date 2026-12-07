; The Windows installer (Inno Setup 6), built by release.yml:
;   ISCC /DAppVersion=X.Y.Z /DExe=<kcalendar.exe> /DOutDir=<folder> packaging\windows\kcalendar.iss
; Per user (no admin prompt), in %LOCALAPPDATA%\Programs\kCalendar, so "Update now" can run the next
; installer silently (/VERYSILENT): see core/src/selfupdate.rs. The app knows it was installed by
; the uninstaller next to it (unins000.exe).

#ifndef AppVersion
  #error Pass /DAppVersion=X.Y.Z
#endif
#ifndef Exe
  #define Exe "..\..\target\release\kcalendar.exe"
#endif
#ifndef OutDir
  #define OutDir "..\..\target\windows"
#endif

[Setup]
; never change: it is how Windows knows a new version replaces this one
AppId={{4F6A0EA9-2751-4265-B12D-620591BD44E6}
AppName=kCalendar
AppVersion={#AppVersion}
AppVerName=kCalendar {#AppVersion}
AppPublisher=Bolet.io
AppPublisherURL=https://github.com/emilbolet/kCalendar
AppSupportURL=https://github.com/emilbolet/kCalendar/issues
AppUpdatesURL=https://github.com/emilbolet/kCalendar/releases
AppComments=Unofficial calendar for Infomaniak kSuite
VersionInfoVersion={#AppVersion}
VersionInfoCompany=Bolet.io
VersionInfoDescription=kCalendar setup
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\kCalendar
DisableDirPage=auto
DefaultGroupName=kCalendar
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=kcalendar.ico
UninstallDisplayIcon={app}\kcalendar.exe
UninstallDisplayName=kCalendar
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir={#OutDir}
OutputBaseFilename=kCalendar-{#AppVersion}-windows-x64-setup
; a running kCalendar is not closed: its exe is moved aside (see CurStepChanged), the new one is
; used from the next start ("Update now" starts it at once)
CloseApplications=no
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Exe}"; DestDir: "{app}"; DestName: "kcalendar.exe"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
; AppUserModelID as kCalendar's notifications use it (app/src/notify.rs), so Windows groups them
Name: "{autoprograms}\kCalendar"; Filename: "{app}\kcalendar.exe"; AppUserModelID: "org.kcalendar.KCalendar"
Name: "{autodesktop}\kCalendar"; Filename: "{app}\kcalendar.exe"; Tasks: desktopicon

[Run]
; not after a silent install: "Update now" starts the new version itself
Filename: "{app}\kcalendar.exe"; Description: "{cm:LaunchProgram,kCalendar}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: files; Name: "{app}\kcalendar.exe.old"

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  RunValue = 'KCalendar';
  AppIdKey = 'Software\Classes\AppUserModelId\org.kcalendar.KCalendar';

{ Windows lets a running exe be renamed, not overwritten: move a running kCalendar aside, so the new
  one can be written. kCalendar removes the .old file at its next start. }
procedure CurStepChanged(CurStep: TSetupStep);
var
  Exe: String;
begin
  if CurStep = ssInstall then
  begin
    Exe := ExpandConstant('{app}\kcalendar.exe');
    if FileExists(Exe) then
    begin
      DeleteFile(Exe + '.old');
      if not RenameFile(Exe, Exe + '.old') then
        Log('could not move ' + Exe + ' aside');
    end;
  end;
end;

{ Uninstalling: quit this copy of kCalendar (not a portable one elsewhere), then remove what it
  wrote into the registry: "Start at login" when it points here, and its notification identity. }
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Exe, Cmd: String;
  Code: Integer;
begin
  Exe := ExpandConstant('{app}\kcalendar.exe');
  if CurUninstallStep = usUninstall then
  begin
    Exec('powershell.exe',
      '-NoProfile -NonInteractive -Command "Get-Process kcalendar -ErrorAction SilentlyContinue | ' +
      'Where-Object { $_.Path -eq ''' + Exe + ''' } | Stop-Process -Force"',
      '', SW_HIDE, ewWaitUntilTerminated, Code);
    Sleep(500);
  end;
  if CurUninstallStep = usPostUninstall then
  begin
    if RegQueryStringValue(HKCU, RunKey, RunValue, Cmd) and (Pos(Lowercase(Exe), Lowercase(Cmd)) > 0) then
      RegDeleteValue(HKCU, RunKey, RunValue);
    RegDeleteKeyIncludingSubkeys(HKCU, AppIdKey);
  end;
end;
