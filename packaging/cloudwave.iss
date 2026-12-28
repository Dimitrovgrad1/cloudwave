#ifndef AppVersion
  #error AppVersion required
#endif
#ifndef Payload
  #error Payload required
#endif
#define PlayerMutex "Local\CloudWave.SingleInstance"

[Setup]
AppId=io.github.cloudwave
AppName=CloudWave
AppVersion={#AppVersion}
AppPublisher=CloudWave
AppMutex={#PlayerMutex}
DefaultDirName={localappdata}\Programs\CloudWave
DefaultGroupName=CloudWave
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
ChangesAssociations=yes
WizardStyle=modern
UninstallDisplayIcon={app}\CloudWave.exe
SetupIconFile=..\assets\icons\cloudwave.ico
OutputDir=..\dist
OutputBaseFilename=CloudWave_{#AppVersion}_x64-setup
Compression=lzma2/fast
SolidCompression=yes
RestartApplications=no
CloseApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#Payload}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\CloudWave"; Filename: "{app}\CloudWave.exe"; WorkingDir: "{app}"
Name: "{userdesktop}\CloudWave"; Filename: "{app}\CloudWave.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\cloudwave"; ValueType: string; ValueData: "URL:CloudWave"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\cloudwave"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\cloudwave\DefaultIcon"; ValueType: string; ValueData: """{app}\CloudWave.exe"",0"
Root: HKCU; Subkey: "Software\Classes\cloudwave\shell\open\command"; ValueType: string; ValueData: """{app}\CloudWave.exe"" ""%1"""
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "CloudWave"; Flags: dontcreatekey uninsdeletevalue

[Run]
Filename: "{app}\CloudWave.exe"; WorkingDir: "{app}"; Description: "{cm:LaunchProgram,CloudWave}"; Flags: postinstall nowait skipifsilent
Filename: "{app}\CloudWave.exe"; WorkingDir: "{app}"; Flags: nowait; Check: RestartAfterUpdate

[Code]
function RestartAfterUpdate: Boolean;
var
  I: Integer;
begin
  Result := False;
  if WizardSilent then
    for I := 1 to ParamCount do
      if CompareText(ParamStr(I), '/RESTARTCLOUDWAVE') = 0 then
        Result := True;
end;

function InitializeSetup: Boolean;
var
  I: Integer;
begin
  Result := True;
  if RestartAfterUpdate then
  begin
    for I := 1 to 150 do
    begin
      if not CheckForMutexes('{#PlayerMutex}') then
        Exit;
      Sleep(100);
    end;
    Result := False;
  end;
end;
