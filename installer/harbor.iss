; Inno Setup script for Harbor. Build it with ..\build-installer.ps1, which passes AppVersion from Cargo.toml.
; Installs for the current user only (no admin prompt) into %LOCALAPPDATA%\Programs\Harbor.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
; Never change AppId: Windows uses it to recognise upgrades and the uninstaller.
AppId={{6E58F4DB-A3C2-4383-8243-E318004D4FE9}
AppName=Harbor
AppVersion={#AppVersion}
AppVerName=Harbor {#AppVersion}
AppPublisher=Harbor
DefaultDirName={autopf}\Harbor
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=HarborSetup-{#AppVersion}
SetupIconFile=..\assets\harbor.ico
UninstallDisplayIcon={app}\harbor.exe
UninstallDisplayName=Harbor
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Harbor is quit with its own --quit (which brings the taskbar back) rather than being force-closed.
CloseApplications=no

[Tasks]
Name: "autostart"; Description: "Start Harbor when I sign in"
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "..\target\release\harbor.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Harbor"; Filename: "{app}\harbor.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\Harbor"; Filename: "{app}\harbor.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Registry]
; Created by Harbor itself (--autostart on); removed here on uninstall.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "Harbor"; ValueType: none; Flags: dontcreatekey uninsdeletevalue

[Run]
Filename: "{app}\harbor.exe"; Parameters: "--autostart on"; Tasks: autostart; Flags: runhidden waituntilterminated
Filename: "{app}\harbor.exe"; Parameters: "--autostart off"; Tasks: not autostart; Flags: runhidden waituntilterminated
Filename: "{app}\harbor.exe"; Description: "Start Harbor now"; WorkingDir: "{app}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; Quit the dock first so the taskbar comes back and the exe can be deleted.
Filename: "{app}\harbor.exe"; Parameters: "--quit"; Flags: runhidden waituntilterminated; RunOnceId: "QuitHarbor"

[Code]
// Before installing (or upgrading): quit any Harbor that's running, wherever it was started from,
// using the new exe's --quit so it works on a first install too.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  ExtractTemporaryFile('harbor.exe');
  Exec(ExpandConstant('{tmp}\harbor.exe'), '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Result := '';
end;

// After uninstalling: offer to remove the settings (pinned apps and options) too.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Dir: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    Dir := ExpandConstant('{userappdata}\Harbor');
    if DirExists(Dir) then
      if SuppressibleMsgBox('Also remove your Harbor settings (pinned apps and options)?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
        DelTree(Dir, True, True, True);
  end;
end;
