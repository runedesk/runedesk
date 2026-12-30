# Builds the program, its installer, and an archive for people who do not want to install
# anything. Needs cargo-about and the compiler of Inno Setup 6. Both files end up in
# `packages` below Cargo's target folder.
param(
    [string] $CargoAbout = 'cargo-about',
    [string] $InnoSetup = 'ISCC'
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location (Join-Path $PSScriptRoot '../..')

$name = 'runedesk-app'
$target = 'x86_64-pc-windows-msvc'
$metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
$version = $metadata.packages[0].version

$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$flags = @(
    # Without this, the program would need a runtime from Microsoft that not every computer has.
    '-Ctarget-feature=+crt-static'
    # The program names the places of its errors. Those are nobody's own folders.
    "--remap-path-prefix=$cargoHome=cargo"
    "--remap-path-prefix=$($metadata.target_directory)=target"
)
# This separator allows spaces in the paths.
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char] 0x1f
# The same for the one library in C that names its files. It uses the short form of the
# path for most of them.
$shortHome = (New-Object -ComObject Scripting.FileSystemObject).GetFolder($cargoHome).ShortPath
$env:AWS_LC_SYS_CFLAGS = "/d1trimfile:$cargoHome\ /d1trimfile:$shortHome\"
cargo build --locked --release --target $target

$packages = Join-Path $metadata.target_directory 'packages'
$files = Join-Path $packages 'windows'
if (Test-Path $files) { Remove-Item -Recurse -Force $files }
New-Item -ItemType Directory -Force $files | Out-Null
Copy-Item (Join-Path $metadata.target_directory "$target/release/runedesk.exe") "$files/$name.exe"
& $CargoAbout generate --locked --fail -c packaging/about.toml -o "$files/THIRD-PARTY.txt" packaging/about.hbs
Copy-Item ../LICENSE "$files/LICENSE.txt"

# The console that comes with Windows does not pass on the pictures that programs send. This
# one from Microsoft does. The library for terminals takes it if it is beside the program.
$console = 'microsoft.windows.console.conpty'
$consoleVersion = '1.25.261218001'
$consoleHash = '86E2D70F26646B6D717471D31D3C66651DE9C2D96FD3E893A798E1682C9054ED'
$archive = Join-Path $packages 'console.zip'
$source = "https://api.nuget.org/v3-flatcontainer/$console/$consoleVersion"
Invoke-WebRequest "$source/$console.$consoleVersion.nupkg" -OutFile $archive
$hash = (Get-FileHash $archive -Algorithm SHA256).Hash
if ($hash -ne $consoleHash) { throw "The console is not the one that was tested: $hash" }
$unpacked = Join-Path $packages 'console'
if (Test-Path $unpacked) { Remove-Item -Recurse -Force $unpacked }
Expand-Archive $archive $unpacked
Copy-Item "$unpacked/runtimes/win-x64/native/conpty.dll" $files
Copy-Item "$unpacked/build/native/runtimes/x64/OpenConsole.exe" $files
Get-Content packaging/windows/console-license.txt | Add-Content "$files/THIRD-PARTY.txt"

# RuneDesk looks for an archive with this name, and for the program in this folder in it,
# when it replaces a portable copy.
$portable = Join-Path $packages 'portable'
if (Test-Path $portable) { Remove-Item -Recurse -Force $portable }
$release = "$name-v$version-$target"
New-Item -ItemType Directory "$portable/$release" | Out-Null
Copy-Item "$files/*", "packaging/windows/$name-portable.txt" "$portable/$release"
Compress-Archive -Force -Path "$portable/$release" -DestinationPath "$packages/$release.zip"

$numbers = $version.Split('-')[0]
& $InnoSetup /Qp "/DVersion=$version" "/DNumbers=$numbers" "/DFiles=$files" "/DOutput=$packages" packaging/windows/runedesk.iss
Get-ChildItem $packages -Filter "*-v$version-$target*"
