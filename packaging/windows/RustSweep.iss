; Build with ISCC /DAppVersion=0.1.0 /DAppBinary=<absolute path> RustSweep.iss.
;
; Per-user install (no administrator prompt) into %LOCALAPPDATA%\Programs\RustSweep.
; The in-app updater (src/sys/windows.rs) recognises an installed copy by
; unins000.exe next to rustsweep.exe, downloads this setup, runs it with
; /SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS and quits. The [Run]
; entry checked by WizardSilent starts the updated app again afterwards.
#ifndef AppVersion
#define AppVersion "0.1.0"
#endif
#ifndef AppBinary
#define AppBinary "..\..\target\release\rustsweep.exe"
#endif

[Setup]
AppId={{CE483747-4D8F-47FC-B1AC-078D743C13CB}
AppName=RustSweep
AppVersion={#AppVersion}
AppVerName=RustSweep {#AppVersion}
AppPublisher=tuancris
AppPublisherURL=https://github.com/tuancris/rustsweep
AppSupportURL=https://github.com/tuancris/rustsweep/issues
AppUpdatesURL=https://github.com/tuancris/rustsweep/releases
VersionInfoVersion={#AppVersion}
PrivilegesRequired=lowest
DefaultDirName={autopf}\RustSweep
DefaultGroupName=RustSweep
DisableProgramGroupPage=yes
DisableDirPage=auto
DisableStartupPrompt=yes
ShowLanguageDialog=auto
LanguageDetectionMethod=uilanguage
SetupIconFile=..\icons\rustsweep.ico
UninstallDisplayIcon={app}\rustsweep.exe
UninstallDisplayName=RustSweep
LicenseFile=..\..\LICENSE
OutputDir=..\..\dist
OutputBaseFilename=rustsweep-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "vi"; MessagesFile: "Vietnamese.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#AppBinary}"; DestDir: "{app}"; DestName: "rustsweep.exe"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{group}\RustSweep"; Filename: "{app}\rustsweep.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\RustSweep"; Filename: "{app}\rustsweep.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\rustsweep.exe"; WorkingDir: "{app}"; Description: "{cm:LaunchProgram,RustSweep}"; Flags: postinstall nowait skipifsilent
; Relaunch after a silent in-app update.
Filename: "{app}\rustsweep.exe"; WorkingDir: "{app}"; Flags: nowait; Check: WizardSilent
