; The Toolcrab installer for Windows (Inno Setup 6.3 or later): per user, no admin prompt,
; into %LOCALAPPDATA%\Programs\Toolcrab. packaging/windows/build-installer.ps1 builds the exes
; and compiles this with:
;
;   ISCC.exe /DAppVersion=<x.y.z[-pre]> /DArch=<x64|arm64> packaging\windows\toolcrab.iss
;
; Layout: toolcrab.exe (the GUI program, also the CLI and `toolcrab mcp`) in the install dir,
; toolcrab-cli.exe (the console entry, crates/toolcrab_cli) in its bin folder, which it finds
; the app from and which the optional task adds to the user's PATH.
;
; In-app updates run it as `<setup>.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /RELAUNCH=1
; /LOG=<cache>\updates\install.log` (crates/toolcrab_update service): the Restart Manager closes
; a running Toolcrab first (CloseApplications=force), and /RELAUNCH=1 starts the new version
; when the install is done.
;
; Signing is off. ISCC /DSign "/Ssigntool=signtool.exe sign ... $f" turns it on for the
; installer and the uninstaller.

#ifndef AppVersion
  #error Pass the version: ISCC /DAppVersion=x.y.z
#endif
#ifndef Arch
  #error Pass the architecture: ISCC /DArch=x64 or /DArch=arm64
#endif
; The file version takes four numbers: 0.1.0-beta.1 is 0.1.0.0 there.
#if Pos("-", AppVersion) > 0
  #define NumericVersion Copy(AppVersion, 1, Pos("-", AppVersion) - 1)
#else
  #define NumericVersion AppVersion
#endif
#if Arch == "x64"
  ; x64os, not x64compatible: an ARM64 Windows gets the native ARM64 installer.
  #define ArchAllowed "x64os"
#elif Arch == "arm64"
  #define ArchAllowed "arm64"
#else
  #error Arch must be x64 or arm64
#endif

#define RepoRoot "..\.."

[Setup]
; Never change the AppId: Windows and every later installer find the installed app by it.
AppId={{D305DF28-AAFF-466A-8020-4E99E475A751}
AppName=Toolcrab
AppVersion={#AppVersion}
AppVerName=Toolcrab {#AppVersion}
AppPublisher=Toolcrab
AppPublisherURL=https://github.com/toolcrab/toolcrab
AppSupportURL=https://github.com/toolcrab/toolcrab/issues
AppUpdatesURL=https://github.com/toolcrab/toolcrab/releases
VersionInfoVersion={#NumericVersion}.0
PrivilegesRequired=lowest
ArchitecturesAllowed={#ArchAllowed}
ArchitecturesInstallIn64BitMode={#ArchAllowed}
DefaultDirName={userpf}\Toolcrab
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
CloseApplications=force
ChangesEnvironment=yes
SetupIconFile={#RepoRoot}\bundle\icon\toolcrab.ico
UninstallDisplayIcon={app}\toolcrab.exe
UninstallDisplayName=Toolcrab
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir={#RepoRoot}\dist
OutputBaseFilename=Toolcrab-{#AppVersion}-windows-{#Arch}-setup
#ifdef Sign
SignTool=signtool
SignedUninstaller=yes
#endif

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"
Name: "it"; MessagesFile: "compiler:Languages\Italian.isl"
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "ptbr"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "tr"; MessagesFile: "compiler:Languages\Turkish.isl"
Name: "uk"; MessagesFile: "compiler:Languages\Ukrainian.isl"

[CustomMessages]
AddToPath=Add toolcrab-cli to PATH (for terminals)
CleanUpFailed=Toolcrab could not clean up everything:
CleanUpUnknown=The clean-up did not finish. These may be left: the MCP server named toolcrab in your AI agents, Toolcrab's status line and hooks in Claude Code's settings.json, and the downloaded models in %LOCALAPPDATA%\toolcrab\models.
CleanUpByHand=The uninstall goes on: it ends a Toolcrab that still runs and removes the program. So nothing can be run again; do by hand what is left.

[Tasks]
Name: "addtopath"; Description: "{cm:AddToPath}"

[Files]
Source: "{#RepoRoot}\target\release\toolcrab.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\target\release\toolcrab-cli.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "{#RepoRoot}\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\target\release\THIRD-PARTY-LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\THIRD-PARTY-NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\THIRD-PARTY-THEMES.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Toolcrab"; Filename: "{app}\toolcrab.exe"

[Registry]
; The login item the app writes (toolcrab_platform login_item): removed with the app, never
; created here.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Toolcrab"; Flags: uninsdeletevalue dontcreatekey
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"; ValueType: none; ValueName: "Toolcrab"; Flags: uninsdeletevalue dontcreatekey

[Run]
Filename: "{app}\toolcrab.exe"; Description: "{cm:LaunchProgram,Toolcrab}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\toolcrab.exe"; Flags: nowait; Check: RelaunchAsked

[Code]
const
  EnvironmentKey = 'Environment';

{ An in-app update passed /RELAUNCH=1: start the new version after the silent install. }
function RelaunchAsked: Boolean;
begin
  Result := ExpandConstant('{param:RELAUNCH|0}') = '1';
end;

function BinDir: String;
begin
  Result := ExpandConstant('{app}\bin');
end;

{ The position of Dir in ';' + Path + ';', ignoring case; 0 when it is not there. }
function DirPos(Path, Dir: String): Integer;
begin
  Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Path) + ';');
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Path: String;
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
  begin
    if not RegQueryStringValue(HKCU, EnvironmentKey, 'Path', Path) then
      Path := '';
    if DirPos(Path, BinDir) = 0 then
    begin
      if (Path <> '') and (Copy(Path, Length(Path), 1) <> ';') then
        Path := Path + ';';
      RegWriteExpandStringValue(HKCU, EnvironmentKey, 'Path', Path + BinDir);
    end;
  end;
end;

{ S as a PowerShell single-quoted literal. PowerShell also reads the curly quotes U+2018 to
  U+201B as single quotes (a profile folder O<U+2019>Brien), so each of the five is doubled. }
function PowerShellQuoted(S: String): String;
begin
  Result := S;
  StringChangeEx(Result, '''', '''''', True);
  StringChangeEx(Result, #$2018, #$2018#$2018, True);
  StringChangeEx(Result, #$2019, #$2019#$2019, True);
  StringChangeEx(Result, #$201A, #$201A#$201A, True);
  StringChangeEx(Result, #$201B, #$201B#$201B, True);
  Result := '''' + Result + '''';
end;

{ Ends every toolcrab.exe that runs from this install (the app, and the `toolcrab.exe mcp`
  servers agents start) and its toolcrab-cli.exe: a running one keeps its file and the folder,
  and the app writes its login entry back. CleanUp asked the app to quit before. Matching
  the path spares a Toolcrab of another folder or user; the taskkill fallback, for when
  PowerShell fails or one is left, ends every toolcrab.exe of this user. }
procedure StopToolcrab;
var
  App, Cli, Script: String;
  ResultCode: Integer;
begin
  App := ExpandConstant('{app}\toolcrab.exe');
  Cli := ExpandConstant('{app}\bin\toolcrab-cli.exe');
  Script := '$paths = ' + PowerShellQuoted(App) + ', ' + PowerShellQuoted(Cli) + '; '
    + 'function Ours { Get-CimInstance Win32_Process | Where-Object { $paths -contains $_.ExecutablePath } }; '
    + '$ids = @(Ours | ForEach-Object { $_.ProcessId }); '
    + 'if ($ids) { Stop-Process -Id $ids -Force -ErrorAction SilentlyContinue; '
    + 'Wait-Process -Id $ids -Timeout 10 -ErrorAction SilentlyContinue }; '
    + 'exit [int](@(Ours).Count -gt 0)';
  if not Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -Command "' + Script + '"', '', SW_HIDE,
    ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
  begin
    Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM toolcrab.exe /IM toolcrab-cli.exe', '',
      SW_HIDE, ewWaitUntilTerminated, ResultCode);
    Sleep(1000);
  end;
end;

{ Runs `toolcrab uninstall --yes` before the files go: it takes this copy out of this user's
  agents, quits the app, removes its login entry and deletes the downloaded models and updates; the
  settings, history and recordings stay. Only the uninstaller runs it: an update installs over the
  old version. It is ended after 180 s, because the app alone may take 65 s to quit. A failure never
  stops the uninstall: the lines the command wrote to stderr (saved again as UTF-8 with a BOM for
  LoadStringsFromFile) are shown in one message, or only logged when the uninstall is silent. }
procedure CleanUp;
var
  App, Errors, Script, Details, Notice: String;
  Lines: TArrayOfString;
  ResultCode, I: Integer;
begin
  App := ExpandConstant('{app}\toolcrab.exe');
  if not FileExists(App) then
    Exit;
  Errors := ExpandConstant('{tmp}\clean-up.txt');
  Script := '$ErrorActionPreference = ''Stop''; $f = ' + PowerShellQuoted(Errors) + '; '
    + '$p = Start-Process -FilePath ' + PowerShellQuoted(App) + ' -ArgumentList ''uninstall --yes'' '
    + '-WindowStyle Hidden -PassThru -RedirectStandardError $f; $null = $p.Handle; '
    + 'if (-not $p.WaitForExit(180000)) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue; exit 1 }; '
    + 'if ($p.ExitCode -eq 0) { exit 0 }; '
    + '(Get-Content -LiteralPath $f -Encoding UTF8) | Set-Content -LiteralPath $f -Encoding UTF8; exit 1';
  if Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -Command "' + Script + '"', '', SW_HIDE,
    ewWaitUntilTerminated, ResultCode) and (ResultCode = 0) then
    Exit;
  Details := '';
  if LoadStringsFromFile(Errors, Lines) then
    for I := 0 to GetArrayLength(Lines) - 1 do
      if Trim(Lines[I]) <> '' then
        Details := Details + Lines[I] + #13#10;
  if Details = '' then
    Details := CustomMessage('CleanUpUnknown') + #13#10;
  Notice := CustomMessage('CleanUpFailed') + #13#10#13#10 + Details + #13#10
    + CustomMessage('CleanUpByHand');
  Log(Notice);
  if not UninstallSilent then
    SuppressibleMsgBox(Notice, mbError, MB_OK, IDOK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Path: String;
  Wrapped: String;
  At: Integer;
begin
  { usUninstall comes after the confirmation and before any file is removed. }
  if CurUninstallStep = usUninstall then
  begin
    { First, so no Claude Code session starts toolcrab.exe again after StopToolcrab. }
    CleanUp;
    StopToolcrab;
  end;
  if (CurUninstallStep = usPostUninstall)
    and RegQueryStringValue(HKCU, EnvironmentKey, 'Path', Path) then
  begin
    At := DirPos(Path, BinDir);
    if At > 0 then
    begin
      Wrapped := ';' + Path + ';';
      Delete(Wrapped, At, Length(BinDir) + 1);
      RegWriteExpandStringValue(HKCU, EnvironmentKey, 'Path', Copy(Wrapped, 2, Length(Wrapped) - 2));
    end;
  end;
end;
