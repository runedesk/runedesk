; The installer for Windows. package.ps1 builds it and says where everything is:
; Version (0.3.0-preview.1), Numbers (0.3.0), Files (what to install) and Output.

#define Name "RuneDesk"
; The same as in src/identity.rs.
#define Slug "runedesk-app"
#define PreviewSlug "runedesk-preview"

[Setup]
; Never change this one. It tells Windows which installation a new version replaces.
AppId={{2F611E03-8AFA-42BA-8F18-873E2FD28CC9}
AppName={#Name}
AppVersion={#Version}
AppVerName={#Name} {#Version}
AppPublisher=RuneDesk
AppPublisherURL=https://github.com/runedesk/runedesk
VersionInfoVersion={#Numbers}
; Only for the account that installs it, so nobody needs an administrator.
PrivilegesRequired=lowest
; RuneDesk 0.1 empties the folder without the "App". A preview stays in its own.
DefaultDirName={autopf}\{#Name} App
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
; RuneDesk holds this while it runs. Closing it would end sessions, so the person has
; to do that.
AppMutex={#Slug},{#PreviewSlug}
CloseApplications=no
SetupIconFile=..\..\assets\icon.ico
UninstallDisplayIcon={app}\{#Slug}.exe
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir={#Output}
OutputBaseFilename={#Slug}-v{#Version}-x86_64-pc-windows-msvc-setup

[Tasks]
Name: desktop; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#Files}\*"; Excludes: "conpty.dll,OpenConsole.exe"; DestDir: "{app}"; Flags: ignoreversion
; These stay if they are the same version. A console can end a moment after RuneDesk, and
; nothing can replace it until then.
Source: "{#Files}\conpty.dll"; DestDir: "{app}"
Source: "{#Files}\OpenConsole.exe"; DestDir: "{app}"
; Tells RuneDesk that this program can replace it.
Source: "{#Slug}-installer.txt"; DestDir: "{app}"; Flags: ignoreversion
; A preview that updates itself starts the program again under the name that it had. RuneDesk
; removes this copy once it was started from its shortcut.
Source: "{#Files}\{#Slug}.exe"; DestDir: "{app}"; DestName: "{#PreviewSlug}.exe"; \
    Flags: ignoreversion; Check: HasPreview

; Those of the previews, and the one from while RuneDesk 0.1 was here too.
[InstallDelete]
Type: files; Name: "{autoprograms}\{#Name} Preview.lnk"
Type: files; Name: "{autodesktop}\{#Name} Preview.lnk"
Type: files; Name: "{autoprograms}\{#Name} (new).lnk"
Type: files; Name: "{autodesktop}\{#Name} (new).lnk"

[Icons]
Name: "{autoprograms}\{code:ShortcutName}"; Filename: "{app}\{#Slug}.exe"
Name: "{autodesktop}\{code:ShortcutName}"; Filename: "{app}\{#Slug}.exe"; Tasks: desktop

; Downloads that were never installed would keep the folder.
[UninstallDelete]
Type: filesandordirs; Name: "{app}\.{#Slug}-update-*"
Type: filesandordirs; Name: "{app}\.{#PreviewSlug}-update-*"
Type: dirifempty; Name: "{app}"

[Run]
Filename: "{app}\{#Slug}.exe"; Description: "{cm:LaunchProgram,{#Name}}"; Flags: nowait postinstall skipifsilent

[Code]
function HasPreview: Boolean;
begin
  Result := FileExists(ExpandConstant('{app}\{#PreviewSlug}.exe'));
end;

// RuneDesk 0.1 has shortcuts with the plain name, and removes them when it is removed.
function ShortcutName(Param: String): String;
begin
  if FileExists(ExpandConstant('{localappdata}\Programs\runedesk\RuneDesk.exe')) then
    Result := '{#Name} (new)'
  else
    Result := '{#Name}';
end;
