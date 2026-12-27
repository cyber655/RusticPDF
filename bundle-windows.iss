; The installer for Windows, made with Inno Setup (https://jrsoftware.org).
; Called by bundle-windows.ps1, which passes these on:
;   Version    such as 0.1.0
;   Processor  x64 or arm64
;   App        the folder with the finished app
;   Name       of the installer, without ".exe"

[Setup]
; Never change this: it is how a newer version finds and replaces the old one.
AppId={{DE5AE7FE-61F9-4850-BA82-42F73DE06C0D}
AppName=RusticPDF
AppVersion={#Version}
AppVerName=RusticPDF {#Version}
AppPublisher=Tristan Ruecker
AppPublisherURL=https://github.com/cyber655/rusticpdf
AppUpdatesURL=https://github.com/cyber655/rusticpdf/releases
VersionInfoVersion={#Version}
; Only for the current user, so no administrator is needed.
PrivilegesRequired=lowest
DefaultDirName={autopf}\RusticPDF
DisableProgramGroupPage=yes
#if Processor == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif
MinVersion=10.0
ChangesAssociations=yes
SetupIconFile=assets\icon.ico
UninstallDisplayIcon={app}\RusticPDF.exe
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
OutputDir=dist
OutputBaseFilename={#Name}

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[InstallDelete]
; Those of libraries that the new version no longer uses.
Type: filesandordirs; Name: "{app}\Licenses"

[Files]
Source: "{#App}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{autoprograms}\RusticPDF"; Filename: "{app}\RusticPDF.exe"
Name: "{autodesktop}\RusticPDF"; Filename: "{app}\RusticPDF.exe"; Tasks: desktopicon

[Registry]
; Offers the editor under "Open with" for PDFs and in the settings for default
; apps. Which app opens them by default stays the choice of the user.
Root: HKA; Subkey: "Software\Classes\RusticPDF.pdf"; ValueType: string; ValueData: "PDF"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\RusticPDF.pdf\DefaultIcon"; ValueType: string; ValueData: "{app}\RusticPDF.exe,0"
Root: HKA; Subkey: "Software\Classes\RusticPDF.pdf\shell\open\command"; ValueType: string; ValueData: """{app}\RusticPDF.exe"" ""%1"""
Root: HKA; Subkey: "Software\Classes\.pdf\OpenWithProgids"; ValueType: string; ValueName: "RusticPDF.pdf"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\RusticPDF"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\RusticPDF\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "RusticPDF"
Root: HKA; Subkey: "Software\RusticPDF\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "PDF editor"
Root: HKA; Subkey: "Software\RusticPDF\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pdf"; ValueData: "RusticPDF.pdf"
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "RusticPDF"; ValueData: "Software\RusticPDF\Capabilities"; Flags: uninsdeletevalue

[Run]
Filename: "{app}\RusticPDF.exe"; Description: "{cm:LaunchProgram,RusticPDF}"; Flags: nowait postinstall skipifsilent
