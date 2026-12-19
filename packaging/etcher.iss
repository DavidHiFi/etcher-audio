#ifndef AppVersion
  #define AppVersion "0.3.1.0"
#endif

[Setup]
AppId={{6E7BD142-C897-4EFB-9391-67206E15FFD2}
AppName=Etcher
AppVersion={#AppVersion}
VersionInfoVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\Etcher
DefaultGroupName=Etcher
DisableProgramGroupPage=yes
UsePreviousTasks=no
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0
OutputDir=out
OutputBaseFilename=Etcher-Nightly-Setup-x64
SetupIconFile=..\etcher.ico
UninstallDisplayIcon={app}\Etcher.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=no
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked
Name: "streamdeck"; Description: "Open the Etcher plugin in Stream Deck after setup"; Flags: unchecked; Check: CanOfferStreamDeckPlugin

[Files]
Source: "stage\MicrosoftEdgeWebview2Setup.exe"; Flags: dontcopy
Source: "stage\Etcher.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "stage\etcher-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "stage\etcher-devices.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "stage\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "stage\Etcher.streamDeckPlugin"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Etcher"; Filename: "{app}\Etcher.exe"; WorkingDir: "{app}"
Name: "{userdesktop}\Etcher"; Filename: "{app}\Etcher.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\Etcher.streamDeckPlugin"; Description: "Open the Etcher plugin in Stream Deck"; WorkingDir: "{app}"; Tasks: streamdeck; Flags: shellexec nowait skipifsilent; Check: CanOfferStreamDeckPlugin

[Code]
const
  WebView2ClientKey = 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
  WebView2Bootstrapper = 'MicrosoftEdgeWebview2Setup.exe';

function HasWebView2Version(RootKey: Integer): Boolean;
var
  Version: String;
begin
  Result := RegQueryStringValue(RootKey, WebView2ClientKey, 'pv', Version) and
    (Trim(Version) <> '') and (Trim(Version) <> '0.0.0.0');
end;

function HasWebView2: Boolean;
begin
  Result := HasWebView2Version(HKLM32) or HasWebView2Version(HKCU);
end;

function CanOfferStreamDeckPlugin: Boolean;
var
  PluginFileType: String;
begin
  Result := not WizardSilent and
    RegQueryStringValue(HKCR, '.streamDeckPlugin', '', PluginFileType) and
    (PluginFileType <> '') and
    (FileExists(ExpandConstant('{commonpf64}\Elgato\StreamDeck\StreamDeck.exe')) or
     FileExists(ExpandConstant('{commonpf32}\Elgato\StreamDeck\StreamDeck.exe')) or
     FileExists(ExpandConstant('{localappdata}\Programs\Elgato\StreamDeck\StreamDeck.exe')));
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  Result := '';
  if HasWebView2 then
    Exit;

  WizardForm.PreparingLabel.Caption := 'Installing Microsoft Edge WebView2 Runtime...';
  Log('WebView2 Runtime is missing. Running Microsoft Evergreen Bootstrapper.');
  try
    ExtractTemporaryFile(WebView2Bootstrapper);
  except
    Result := 'Etcher setup could not extract the Microsoft Edge WebView2 installer. ' +
      GetExceptionMessage;
    Log(Result);
    Exit;
  end;

  if not Exec(ExpandConstant('{tmp}\') + WebView2Bootstrapper, '/silent /install',
    ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, ResultCode) then
  begin
    Result := 'Etcher setup could not start the Microsoft Edge WebView2 installer. ' +
      SysErrorMessage(ResultCode);
  end
  else if (ResultCode <> 0) or not HasWebView2 then
  begin
    Result := 'Etcher requires Microsoft Edge WebView2 Runtime. Its installation failed ' +
      '(installer exit code ' + IntToStr(ResultCode) + '). Check your internet connection ' +
      'and run Etcher setup again.';
  end;

  if Result <> '' then
    Log(Result);
end;
