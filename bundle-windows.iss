; The installer for Windows, made with Inno Setup (https://jrsoftware.org).
; Called by bundle-windows.ps1, which passes these on:
;   Version    such as 0.1.0
;   Processor  x64 or arm64
;   App        the folder with the finished app
;   Name       of the installer, without ".exe"

[Setup]
; Never change this: it is how a newer version finds and replaces the old one.
; It is also in [Code] below.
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
; Only asks if Windows is in neither of the two languages.
ShowLanguageDialog=auto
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

[CustomMessages]
en.UpdateTitle=Ready to Update
en.UpdateText=Version %1 is installed. Click Update to replace it with version %2.
en.UpdateButton=&Update
en.SameVersion=Version %1 is already installed. Click Install to install it once more.
en.NewerVersion=Version %1 is already installed, which is newer than this one.%n%nInstall version %2 anyway?
de.UpdateTitle=Bereit zur Aktualisierung
de.UpdateText=Version %1 ist installiert. Klicken Sie auf "Aktualisieren", um sie durch Version %2 zu ersetzen.
de.UpdateButton=&Aktualisieren
de.SameVersion=Version %1 ist bereits installiert. Klicken Sie auf "Installieren", um sie noch einmal zu installieren.
de.NewerVersion=Version %1 ist bereits installiert und neuer als diese.%n%nTrotzdem Version %2 installieren?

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

[Code]
const
  // Where Windows lists the installed app, named after AppId.
  Entry = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{DE5AE7FE-61F9-4850-BA82-42F73DE06C0D}_is1';

var
  // The version that is there already. Empty if there is none.
  Installed: String;

// The app that installs a newer version of itself, see src/app/install.rs. It
// starts this installer and closes. Empty if somebody else has started it.
function UpdatingApp: String;
begin
  Result := ExpandConstant('{param:UPDATE|}');
end;

// Windows does not let anyone write to a program that is running.
function IsRunning(App: String): Boolean;
var
  Stream: TFileStream;
begin
  Result := False;
  if not FileExists(App) then
    Exit;
  try
    Stream := TFileStream.Create(App, fmOpenReadWrite or fmShareDenyNone);
    Stream.Free;
  except
    Result := True;
  end;
end;

// Gives the app five seconds to close. If other windows of it are open after
// that, the user has to close them, or can cancel the update.
function WaitUntilClosed(App: String): Boolean;
var
  Waited: Integer;
begin
  Result := True;
  Waited := 0;
  while Result and IsRunning(App) do begin
    if Waited < 5000 then begin
      Sleep(200);
      Waited := Waited + 200;
    end else
      Result := SuppressibleMsgBox(FmtMessage(SetupMessage(msgSetupAppRunningError), ['RusticPDF']),
        mbInformation, MB_OKCANCEL, IDCANCEL) = IDOK;
  end;
end;

// Less than 0 if this installer has a newer version than the installed one.
function CompareInstalled: Integer;
var
  Old, This: Int64;
begin
  StrToVersion(Installed, Old);
  StrToVersion('{#Version}', This);
  Result := ComparePackedVersion(Old, This);
end;

function InitializeSetup: Boolean;
begin
  Result := True;
  if not RegQueryStringValue(HKA, Entry, 'DisplayVersion', Installed) then
    Installed := '';
  if UpdatingApp <> '' then
    Result := WaitUntilClosed(UpdatingApp)
  else if (Installed <> '') and not WizardSilent then
    if CompareInstalled > 0 then
      Result := MsgBox(FmtMessage(CustomMessage('NewerVersion'), [Installed, '{#Version}']),
        mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
end;

// An update keeps what was chosen the first time.
function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := (PageID = wpSelectTasks) and (Installed <> '');
end;

procedure CurPageChanged(PageID: Integer);
begin
  if (PageID <> wpReady) or (Installed = '') then
    Exit;
  WizardForm.PageDescriptionLabel.Caption := 'RusticPDF {#Version}';
  if CompareInstalled < 0 then begin
    WizardForm.PageNameLabel.Caption := CustomMessage('UpdateTitle');
    WizardForm.ReadyLabel.Caption := FmtMessage(CustomMessage('UpdateText'), [Installed, '{#Version}']);
    WizardForm.NextButton.Caption := CustomMessage('UpdateButton');
  end else if CompareInstalled = 0 then
    WizardForm.ReadyLabel.Caption := FmtMessage(CustomMessage('SameVersion'), [Installed]);
end;

// Opens the app again with its files, also if the update was canceled or failed.
procedure DeinitializeSetup;
var
  Files: String;
  Code: Integer;
begin
  if UpdatingApp = '' then
    Exit;
  Files := ExpandConstant('{param:OPEN|}');
  if Files <> '' then begin
    StringChangeEx(Files, '|', '" "', True);
    Files := '"' + Files + '"';
  end;
  Exec(UpdatingApp, Files, '', SW_SHOWNORMAL, ewNoWait, Code);
end;
