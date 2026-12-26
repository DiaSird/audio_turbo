<#
.SYNOPSIS
Lets `cargo build` work with the MSVC toolchain but without the Windows SDK.

.DESCRIPTION
Linking a Rust program for MSVC needs import libraries such as kernel32.lib and
ucrt.lib, which normally come from the Windows SDK. This script makes them from
the DLLs of the running Windows, using `dumpbin` and `lib` from the Visual
Studio C++ build tools, and writes `.cargo/no-sdk.toml`, which
`.cargo/config.toml` includes when it exists.

Run it once per clone, and again after updating Visual Studio:

    powershell -ExecutionPolicy Bypass -File scripts/setup-no-sdk.ps1

Delete `.cargo/no-sdk.toml` to go back to the Windows SDK.
#>
$ErrorActionPreference = 'Stop'

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path $vswhere)) { throw 'Visual Studio (Build Tools) is not installed.' }
$msvc = & $vswhere -all -products * -property installationPath |
    ForEach-Object { Get-ChildItem (Join-Path $_ 'VC\Tools\MSVC') -Directory -ErrorAction SilentlyContinue } |
    Where-Object { Test-Path (Join-Path $_.FullName 'bin\Hostx64\x64\link.exe') } |
    Sort-Object { [version]$_.Name } | Select-Object -Last 1
if (-not $msvc) { throw 'The Visual Studio C++ x64 build tools are not installed.' }
$bin = Join-Path $msvc.FullName 'bin\Hostx64\x64'

$cargoDir = Join-Path (Split-Path $PSScriptRoot) '.cargo'
$out = Join-Path $cargoDir 'no-sdk-libs'
New-Item -ItemType Directory -Force $out | Out-Null

function New-ImportLibrary([string]$name, [string]$dll, [string[]]$exports) {
    $def = Join-Path $out "$name.def"
    $lines = @("LIBRARY `"$dll`"", 'EXPORTS') + ($exports | ForEach-Object { "    $_" })
    [IO.File]::WriteAllLines($def, [string[]]$lines)
    $log = & "$bin\lib.exe" /nologo "/def:$def" /machine:x64 "/out:$out\$name.lib"
    if ($LASTEXITCODE -ne 0) { throw "lib.exe failed for ${name}: $log" }
    Remove-Item $def, "$out\$name.exp"
}

function Get-DllExport([string]$dll) {
    $names = & "$bin\dumpbin.exe" /nologo /exports (Join-Path $env:SystemRoot "System32\$dll") |
        ForEach-Object {
            # "ordinal hint RVA name" or "ordinal hint name (forwarded to ...)"
            # Decorated C++ names are skipped: nothing links them.
            if ($_ -match '^\s+\d+\s+[0-9A-F]+\s+(?:[0-9A-F]{8}\s+)?([A-Za-z_]\w*)(?:\s|$)') { $Matches[1] }
        }
    if (-not $names) { throw "No exports found in $dll" }
    $names
}

# Library name -> DLL. These are what the Rust standard library and the C
# runtime link, and the dependencies that do not bring their own.
$libraries = [ordered]@{
    kernel32 = 'kernel32.dll'
    ntdll    = 'ntdll.dll'
    userenv  = 'userenv.dll'
    ws2_32   = 'ws2_32.dll'
    dbghelp  = 'dbghelp.dll'
    ucrt     = 'ucrtbase.dll'
    advapi32 = 'advapi32.dll'
    gdi32    = 'gdi32.dll'
    opengl32 = 'opengl32.dll'
    shell32  = 'shell32.dll'
    user32   = 'user32.dll'
}
# ucrtbase.dll also has exception handling functions that programs must take
# from the Visual C++ runtime, vcruntime.lib.
$vcruntime = & "$bin\dumpbin.exe" /nologo /exports "$($msvc.FullName)\lib\x64\vcruntime.lib" |
    ForEach-Object { if ($_ -match '^\s+([A-Za-z_]\w*)\s*$') { $Matches[1] } }
foreach ($name in $libraries.Keys) {
    $exports = Get-DllExport $libraries[$name]
    if ($name -eq 'ucrt') { $exports = $exports | Where-Object { $_ -cnotin $vcruntime } }
    New-ImportLibrary $name $libraries[$name] $exports
}
# An API set: resolved by the loader, there is no such file to read.
New-ImportLibrary 'synchronization' 'api-ms-win-core-synch-l1-2-0.dll' `
    @('WaitOnAddress', 'WakeByAddressAll', 'WakeByAddressSingle')

$toml = @"
# Written by scripts/setup-no-sdk.ps1. Delete this file to use the Windows SDK.
[target.x86_64-pc-windows-msvc]
linker = '$bin\link.exe'

[env]
LIB = { value = '$($msvc.FullName)\lib\x64;$out', force = true }
"@
# UTF-8 without a byte order mark, whatever the PowerShell version.
[IO.File]::WriteAllText((Join-Path $cargoDir 'no-sdk.toml'), $toml)
Write-Host "Ready: cargo now builds without the Windows SDK (MSVC $($msvc.Name))."
