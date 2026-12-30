# Installs RuneDesk next to what RuneDesk 0.1 has on a computer, opens its window and
# removes it again. Only for disposable machines. Mesa is a folder with a software
# renderer, because such machines have no OpenGL.
param(
    [Parameter(Mandatory)] [string] $Installer,
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $Mesa
)
$ErrorActionPreference = 'Stop'

$name = 'runedesk-app'
$previewName = 'runedesk-preview'
$app = Join-Path $env:LOCALAPPDATA 'Programs\RuneDesk App'
$program = Join-Path $app "$name.exe"
$preview = Join-Path $app "$previewName.exe"
$menu = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
$shortcut = Join-Path $menu 'RuneDesk.lnk'
$shortcutBesideOld = Join-Path $menu 'RuneDesk (new).lnk'
$library = Join-Path $env:LOCALAPPDATA 'RuneDesk\native\runedesk.sqlite3'
$silent = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'
$oldApp = Join-Path $env:LOCALAPPDATA 'Programs\runedesk'
$oldProgram = Join-Path $oldApp 'RuneDesk.exe'
$oldProfile = Join-Path $env:APPDATA 'RuneDesk\runedesk.json'
$fixture = Join-Path $PSScriptRoot '../../tests/fixtures/v1/mixed-protocols.json'

function Confirm-That([bool] $Condition, [string] $What) {
    if (-not $Condition) { throw "Not true: $What" }
    Write-Output "ok: $What"
}

function Invoke-Setup([string] $Path, [string[]] $Arguments = $silent) {
    # Setup programs go on in the background, so nothing but the process says when they end.
    (Start-Process $Path $Arguments -PassThru -Wait).ExitCode
}

# The last step of a removal runs from a copy, after the process that was waited for.
function Wait-Gone([string] $Path) {
    $deadline = (Get-Date).AddSeconds(30)
    while ((Test-Path $Path) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
    -not (Test-Path $Path)
}

function Confirm-OldProfile {
    $same = (Get-FileHash $oldProfile).Hash -eq (Get-FileHash $fixture).Hash
    Confirm-That $same 'what someone had in RuneDesk 0.1 is unchanged'
}

# In place of RuneDesk 0.1: its program, its shortcut and its sessions.
New-Item -ItemType Directory -Force $oldApp, (Split-Path $oldProfile) | Out-Null
Set-Content $oldProgram, $shortcut 'RuneDesk 0.1'
Copy-Item $fixture $oldProfile

Confirm-That ((Invoke-Setup $Installer) -eq 0) 'it installs without an administrator'
Confirm-That (Test-Path $shortcutBesideOld) 'it is in the start menu'
Confirm-That ((Get-Content $shortcut) -eq 'RuneDesk 0.1') 'and so is RuneDesk 0.1'
Confirm-That ((& $program --version | Out-String).Trim() -eq "$name $Version") 'it says its version'
Confirm-That (Test-Path (Join-Path $app "$name-installer.txt")) 'it knows where it came from'
Confirm-That ((Get-Item $program).VersionInfo.ProductName -eq 'RuneDesk') 'it has its details'
$imports = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($program))
Confirm-That (-not $imports.Contains('VCRUNTIME140')) 'it needs no runtime from Microsoft'
foreach ($file in 'conpty.dll', 'OpenConsole.exe') {
    $signature = Get-AuthenticodeSignature (Join-Path $app $file)
    Confirm-That ($signature.Status -eq 'Valid') "it has $file from Microsoft"
}

Copy-Item (Join-Path $Mesa '*.dll') $app
# Mesa would try Direct3D first, which has nothing to draw with here either.
$env:GALLIUM_DRIVER = 'llvmpipe'
$errors = New-TemporaryFile
$running = Start-Process $program -PassThru -RedirectStandardError $errors
# The PowerShell that comes with Windows forgets how a program ended without this.
$null = $running.Handle
$deadline = (Get-Date).AddMinutes(1)
do {
    Start-Sleep -Milliseconds 500
    $running.Refresh()
    if ($running.HasExited) {
        throw "RuneDesk ended by itself with $($running.ExitCode): $(Get-Content $errors -Raw)"
    }
} until (($running.MainWindowTitle -eq 'RuneDesk' -and (Test-Path $library)) -or (Get-Date) -gt $deadline)
if ($running.MainWindowTitle -ne 'RuneDesk') { Get-Content $errors }
Confirm-That ($running.MainWindowTitle -eq 'RuneDesk') "its window opens, not '$($running.MainWindowTitle)'"
Confirm-That (Test-Path $library) 'it has a library'
$second = Start-Process $program -PassThru
$null = $second.Handle
Confirm-That $second.WaitForExit(15000) 'a second start leaves it to the first'
Confirm-That ($second.ExitCode -eq 0) 'without an error'

Confirm-That ((Invoke-Setup $Installer) -ne 0) 'it is not replaced while it runs'
Confirm-That (-not $running.HasExited) 'and goes on'
Confirm-That $running.CloseMainWindow() 'its window closes'
Confirm-That $running.WaitForExit(15000) 'and the program ends'
Confirm-That ($running.ExitCode -eq 0) 'without an error either'
Confirm-That ((Invoke-Setup $Installer) -eq 0) 'then it can be replaced'

# A preview was here, and its program still starts under the old name after an update.
Set-Content $preview 'a preview'
New-Item (Join-Path $menu 'RuneDesk Preview.lnk') | Out-Null
Confirm-That ((Invoke-Setup $Installer) -eq 0) 'it takes the place of a preview'
Confirm-That ((& $preview --version | Out-String).Trim() -eq "$previewName $Version") 'which is new too'
Confirm-That (-not (Test-Path (Join-Path $menu 'RuneDesk Preview.lnk'))) 'without its shortcut'
Confirm-That ((& $program --version | Out-String).Trim() -eq "$name $Version") 'under the new name'
Confirm-That (Wait-Gone $preview) 'it removes the old one'

foreach ($each in $name, $previewName) {
    New-Item -ItemType Directory (Join-Path $app ".$each-update-0123456789abcdef") | Out-Null
}
Get-ChildItem $Mesa -Filter *.dll | ForEach-Object { Remove-Item (Join-Path $app $_.Name) }
Confirm-That ((Invoke-Setup (Join-Path $app 'unins000.exe')) -eq 0) 'it can be removed'
Confirm-That (Wait-Gone $app) 'nothing of the program stays'
Confirm-That (-not (Test-Path $shortcutBesideOld)) 'nor of its shortcut'
Confirm-That (Test-Path $library) 'the library stays'

# Someone can go back to RuneDesk 0.1, or remove it once they no longer need it.
Confirm-That ((Get-Content $oldProgram) -eq 'RuneDesk 0.1') 'RuneDesk 0.1 stays'
Confirm-That ((Get-Content $shortcut) -eq 'RuneDesk 0.1') 'and so does its shortcut'
Confirm-OldProfile
Confirm-That ((Invoke-Setup $Installer) -eq 0) 'the new one can be installed again'
Remove-Item -Recurse $oldApp, $shortcut
Confirm-That ((& $program --version | Out-String).Trim() -eq "$name $Version") 'without RuneDesk 0.1, the new one still works'
Confirm-That (Test-Path $shortcutBesideOld) 'and is in the start menu'
Confirm-That ((Invoke-Setup $Installer) -eq 0) 'a new version arrives'
Confirm-That (Test-Path $shortcut) 'and has the plain name now'
Confirm-That (-not (Test-Path $shortcutBesideOld)) 'instead of the other one'
Confirm-OldProfile
