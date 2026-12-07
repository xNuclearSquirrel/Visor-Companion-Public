param([switch]$Tests)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = $PSScriptRoot
$pins = Get-Content (Join-Path $root 'build-toolchain.json') -Raw | ConvertFrom-Json
$vswhere = "${env:ProgramFiles(x86)}/Microsoft Visual Studio/Installer/vswhere.exe"
if (!(Test-Path $vswhere)) { throw 'Install Visual Studio 2022 C++ Build Tools; see docs/reproducible-builds.md.' }
$vs = if ($env:VISOR_VS_PATH) { $env:VISOR_VS_PATH } else { & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath }
if (!$vs) { throw 'Visual Studio C++ tools were not found.' }
Import-Module "$vs/Common7/Tools/Microsoft.VisualStudio.DevShell.dll"
Enter-VsDevShell -VsInstallPath $vs -Arch amd64 -HostArch amd64 -SkipAutomaticLocation -DevCmdArguments "-vcvars_ver=$($pins.msvc) -winsdk=$($pins.windows_sdk)"
. (Join-Path $root 'tools/set-sdk-environment.ps1')
if ($env:VCToolsVersion.TrimEnd('\') -ne $pins.msvc -or $env:WindowsSDKVersion.TrimEnd('\') -ne $pins.windows_sdk) {
    throw "Exact MSVC $($pins.msvc) and Windows SDK $($pins.windows_sdk) are required."
}
foreach ($tool in @(@('cl.exe',$pins.cl_version), @('link.exe',$pins.link_version), @('rc.exe',$pins.rc_version))) {
    $actual = ((Get-Item (Get-Command $tool[0]).Source).VersionInfo.FileVersion -split ' ')[0]
    if ($actual -ne $tool[1]) { throw "$($tool[0]) revision $actual does not match required $($tool[1])." }
}
$rustupRoot = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
$rust = $null
foreach ($candidate in @("$rustupRoot/toolchains/$($pins.rust)-x86_64-pc-windows-msvc/bin", "$rustupRoot/toolchains/stable-x86_64-pc-windows-msvc/bin")) {
    if (Test-Path "$candidate/rustc.exe") {
        $identity = & "$candidate/rustc.exe" -vV
        if ($identity -contains "commit-hash: $($pins.rust_commit)") { $rust = $candidate; break }
    }
}
if (!$rust) { throw "Run: rustup toolchain install $($pins.rust) --profile minimal --target x86_64-pc-windows-msvc" }
$env:PATH = "$rust;$env:PATH"
$env:RUSTC = "$rust/rustc.exe"
$env:RUSTDOC = "$rust/rustdoc.exe"
$cargoRoot = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
# Cargo's encoded form preserves paths containing spaces as one argument.
$flags = @('-C', 'target-feature=+crt-static', '-C', 'link-arg=/Brepro',
    "--remap-path-prefix=$root=/visor-companion",
    "--remap-path-prefix=$cargoRoot=/cargo",
    "--remap-path-prefix=$rustupRoot=/rustup")
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
foreach ($name in @('CL','_CL_','LINK','_LINK_','CFLAGS','CXXFLAGS','ARFLAGS')) {
    Remove-Item "Env:$name" -ErrorAction SilentlyContinue
}
$env:_CL_ = '/Brepro /experimental:deterministic /pathmap:"' + $root + '=C:\visor-companion" /pathmap:"' + $cargoRoot + '=C:\cargo"'
$env:SOURCE_DATE_EPOCH = '0'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_TARGET_DIR = Join-Path $root 'target'
Push-Location $root
try {
    if ($Tests) {
        & "$rust/cargo.exe" test --locked -- --test-threads=1
        if ($LASTEXITCODE) { throw 'Tests failed' }
    } else {
        & "$rust/cargo.exe" build --locked --release
        if ($LASTEXITCODE) { throw 'Build failed' }
        $exe = Join-Path $root 'target/release/visor-companion.exe'
        $hash = (Get-FileHash $exe -Algorithm SHA256).Hash.ToLowerInvariant()
        "$hash  visor-companion.exe" | Set-Content (Join-Path $root 'target/release/SHA256SUMS.txt') -Encoding ascii
        Write-Output "SHA-256: $hash"
    }
} finally { Pop-Location }
