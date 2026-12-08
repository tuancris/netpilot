; Build with ISCC /DAppVersion=0.1.0 /DAppBinary=<absolute path> NetPilot.iss.
;
; Per-user install (no administrator prompt) into %LOCALAPPDATA%\Programs\NetPilot.
#ifndef AppVersion
#define AppVersion "0.1.0"
#endif
#ifndef AppBinary
#define AppBinary "..\..\target\release\netpilot.exe"
#endif

[Setup]
AppId={{7710ADC2-31EB-4FF0-9A6E-84190F1C6CE7}
AppName=NetPilot
AppVersion={#AppVersion}
AppVerName=NetPilot {#AppVersion}
AppPublisher=tuancris
AppPublisherURL=https://github.com/tuancris/netpilot
AppSupportURL=https://github.com/tuancris/netpilot/issues
AppUpdatesURL=https://github.com/tuancris/netpilot/releases
VersionInfoVersion={#AppVersion}
PrivilegesRequired=lowest
DefaultDirName={autopf}\NetPilot
DefaultGroupName=NetPilot
DisableProgramGroupPage=yes
DisableDirPage=auto
DisableStartupPrompt=yes
ShowLanguageDialog=auto
LanguageDetectionMethod=uilanguage
SetupIconFile=..\icons\netpilot.ico
UninstallDisplayIcon={app}\netpilot.exe
UninstallDisplayName=NetPilot
LicenseFile=..\..\LICENSE
OutputDir=..\..\dist
OutputBaseFilename=netpilot-windows-x64-setup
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
Name: "startup"; Description: "{cm:AutoStartProgram,NetPilot}"; GroupDescription: "{cm:AutoStartProgramGroupDescription}"; Flags: unchecked
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#AppBinary}"; DestDir: "{app}"; DestName: "netpilot.exe"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{group}\NetPilot"; Filename: "{app}\netpilot.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\NetPilot"; Filename: "{app}\netpilot.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Registry]
; The same value the "Start with Windows" setting inside the app writes.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "NetPilot"; ValueData: """{app}\netpilot.exe"" --tray"; Flags: uninsdeletevalue; Tasks: startup
; Remove the value on uninstall even when it was turned on from inside the app.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "NetPilot"; Flags: uninsdeletevalue

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM netpilot.exe"; Flags: runhidden; RunOnceId: "StopNetPilot"

[Run]
Filename: "{app}\netpilot.exe"; WorkingDir: "{app}"; Description: "{cm:LaunchProgram,NetPilot}"; Flags: postinstall nowait skipifsilent
; Relaunch after a silent in-app update.
Filename: "{app}\netpilot.exe"; WorkingDir: "{app}"; Flags: nowait; Check: WizardSilent
