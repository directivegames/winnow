; Windows installer for Winnow (Inno Setup 6). `cargo xtask dist`
; compiles it from the staged package folder, after signing the exe:
;
;   ISCC /DVersion=0.1.0 /DFileVersion=0.1.0 /DSource=<stage folder>
;        /DOutputDir=<folder> /DOutputName=<file name without .exe>
;        platform\windows\installer.iss
;
; It asks whether to install for the current user (the default, no
; administrator rights, into %LOCALAPPDATA%\Programs\winnow) or for all
; users (Program Files); /CURRENTUSER and /ALLUSERS choose on the command
; line. Keep AppId: a new setup finds and replaces the install by it.
;
; The app updates itself by running a newer setup silently with
; /RELAUNCH=yes (dg-update's install.rs, from dg-app-kit), which starts it
; again afterwards, with the folder in /OPEN=<folder> when one was shown.
; Do not change that command line or AppId: installed copies run it.

#ifndef Version
  #error Pass /DVersion=<version>
#endif
#ifndef FileVersion
  #define FileVersion Version
#endif
#ifndef Source
  #error Pass /DSource=<staged package folder>
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif
#ifndef OutputName
  #define OutputName "winnow-" + Version + "-windows-x64-setup"
#endif

#define Exe "winnow.exe"

[Setup]
AppId={{5B786918-E30D-4D08-9B58-DF10844B49CD}
AppName=Winnow
AppVersion={#Version}
AppVerName=Winnow {#Version}
AppPublisher=Directive Games
AppPublisherURL=https://github.com/directivegames/winnow
AppSupportURL=https://github.com/directivegames/winnow/issues
AppUpdatesURL=https://github.com/directivegames/winnow/releases
VersionInfoVersion={#FileVersion}
VersionInfoProductName=Winnow
VersionInfoDescription=Winnow Setup
DefaultDirName={autopf}\winnow
DefaultGroupName=Winnow
DisableProgramGroupPage=yes
DisableDirPage=auto
; Just me by default; the first page offers all users.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename={#OutputName}
SetupIconFile=..\..\crates\winnow\resources\winnow.ico
UninstallDisplayIcon={app}\{#Exe}
UninstallDisplayName=Winnow
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Close a running copy before replacing it.
CloseApplications=yes
CloseApplicationsFilter={#Exe}
RestartApplications=no

[Tasks]
Name: desktopicon; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "{#Source}\{#Exe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\README.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Winnow"; Filename: "{app}\{#Exe}"
Name: "{autodesktop}\Winnow"; Filename: "{app}\{#Exe}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#Exe}"; Description: "Start Winnow"; Flags: postinstall nowait skipifsilent
; After an update from the app (silent, /RELAUNCH=yes).
Filename: "{app}\{#Exe}"; Parameters: "{code:RelaunchParams}"; Flags: nowait runasoriginaluser; Check: Relaunch

[UninstallDelete]
Type: dirifempty; Name: "{app}"

[Code]
function Relaunch: Boolean;
begin
  Result := WizardSilent and (CompareText(ExpandConstant('{param:relaunch|no}'), 'yes') = 0);
end;

// The folder Winnow showed before the update, to scan again.
function RelaunchParams(Param: String): String;
begin
  Result := ExpandConstant('{param:open|}');
  if Result <> '' then
    Result := AddQuotes(Result);
end;
