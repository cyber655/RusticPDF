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
; Otherwise it says that it opens the editor again, which only the last page offers.
RestartApplications=no
; Everything goes into the folder of the user. Another one can be given with /DIR=.
DisableDirPage=yes
; Only asks if Windows is in neither of the two languages.
ShowLanguageDialog=auto
ChangesAssociations=yes
SetupIconFile=assets\icon.ico
UninstallDisplayIcon={app}\RusticPDF.exe
; Light or dark like Windows. Needs Inno Setup 6.7 or newer.
WizardStyle=modern dynamic windows11 hidebevels
; On the last page, and at the top right of the others.
WizardImageFile=assets\installer-light.png
WizardImageFileDynamicDark=assets\installer-dark.png
WizardSmallImageFile=assets\icon.png
WizardSmallImageFileDynamicDark=assets\icon.png
WizardSmallImageBackColor=none
WizardSmallImageBackColorDynamicDark=none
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
en.RemoveSettings=Also remove your settings and the list of recent files?
de.RemoveSettings=Sollen auch die Einstellungen und die Liste der letzten Dateien entfernt werden?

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
  Text: String;
begin
  if IsUninstaller then
    Text := SetupMessage(msgUninstallAppRunningError)
  else
    Text := SetupMessage(msgSetupAppRunningError);
  Result := True;
  Waited := 0;
  while Result and IsRunning(App) do begin
    if Waited < 5000 then begin
      Sleep(200);
      Waited := Waited + 200;
    end else
      Result := SuppressibleMsgBox(FmtMessage(Text, ['RusticPDF']),
        mbInformation, MB_OKCANCEL, IDCANCEL) = IDOK;
  end;
end;

function FindWindowEx(Parent, After: HWND; ClassName: String; Title: UINT_PTR): HWND;
external 'FindWindowExW@user32.dll stdcall';
function GetWindowThreadProcessId(Window: HWND; var Process: DWORD): DWORD;
external 'GetWindowThreadProcessId@user32.dll stdcall';
function OpenProcess(Access: DWORD; Inherit: BOOL; Process: DWORD): THandle;
external 'OpenProcess@kernel32.dll stdcall';
function QueryFullProcessImageName(Process: THandle; Flags: DWORD; Path: String; var Size: DWORD): BOOL;
external 'QueryFullProcessImageNameW@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): BOOL;
external 'CloseHandle@kernel32.dll stdcall';

// The program that a window belongs to. Empty if Windows does not tell.
function ProgramOf(Window: HWND): String;
var
  Process, Size: DWORD;
  Handle: THandle;
begin
  Result := '';
  GetWindowThreadProcessId(Window, Process);
  Handle := OpenProcess($1000 { PROCESS_QUERY_LIMITED_INFORMATION }, False, Process);
  if Handle = 0 then
    Exit;
  Size := 1024;
  SetLength(Result, Size);
  if QueryFullProcessImageName(Handle, 0, Result, Size) then
    SetLength(Result, Size)
  else
    Result := '';
  CloseHandle(Handle);
end;

// Does the same as the button at the top right of each window of the app, so it
// still asks about unsaved changes.
procedure CloseWindows(App: String);
var
  Window: HWND;
begin
  // The name that winit gives to its windows. The app also has hidden ones, which
  // have to stay in case the user does not want to close it.
  Window := FindWindowEx(0, 0, 'Window Class', 0);
  while Window <> 0 do begin
    if CompareText(ProgramOf(Window), App) = 0 then
      PostMessage(Window, $0010 { WM_CLOSE }, 0, 0);
    Window := FindWindowEx(0, Window, 'Window Class', 0);
  end;
end;

// Whether the app may be closed. Without a page that asks, only the option decides.
function MayClose: Boolean;
var
  I: Integer;
begin
  Result := WizardForm.PreparingYesRadio.Checked;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/NOCLOSEAPPLICATIONS') = 0 then
      Result := False;
end;

// Inno Setup would close the app with the Restart Manager of Windows right after
// this. That always fails: the app does not know its messages, and a hidden window
// of the graphics library never answers them.
procedure CurStepChanged(CurStep: TSetupStep);
var
  App: String;
begin
  App := ExpandConstant('{app}\RusticPDF.exe');
  if (CurStep <> ssInstall) or not MayClose or not IsRunning(App) then
    Exit;
  CloseWindows(App);
  if not WaitUntilClosed(App) then
    Abort;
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

// Asks whether the settings should go, too. A silent uninstaller keeps them.
procedure RemoveSettings;
var
  Folder: String;
begin
  // The same as in src/app/settings.rs.
  Folder := ExpandConstant('{userappdata}\RusticPDF');
  if UninstallSilent or not DirExists(Folder) then
    Exit;
  if MsgBox(CustomMessage('RemoveSettings'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
    DelTree(Folder, True, True, True);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  App: String;
begin
  App := ExpandConstant('{app}\RusticPDF.exe');
  // An open app could not be removed, and would save its settings again at the end.
  if (CurUninstallStep = usAppMutexCheck) and IsRunning(App) then begin
    CloseWindows(App);
    if not WaitUntilClosed(App) then
      Abort;
  end;
  if CurUninstallStep = usPostUninstall then
    RemoveSettings;
end;
