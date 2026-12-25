$ErrorActionPreference = 'Stop'
$vswhere = "${env:ProgramFiles(x86)}/Microsoft Visual Studio/Installer/vswhere.exe"
$vs = if ($env:VISOR_VS_PATH) { $env:VISOR_VS_PATH } else { & $vswhere -latest -products '*' -property installationPath }
& "$vs/Common7/Tools/Launch-VsDevShell.ps1" -Arch amd64 -HostArch amd64 -SkipAutomaticLocation
. (Join-Path $PSScriptRoot 'tools/set-sdk-environment.ps1')
Push-Location $PSScriptRoot
try {
    New-Item -ItemType Directory -Force target/native-tests | Out-Null
    cl /nologo /EHsc /std:c++17 /O2 /MT /Fe:target/native-tests/memory-stage-test.exe /Fo:target/native-tests/memory-stage-test.obj tests/memory_stage_test.cpp
    if ($LASTEXITCODE) {throw 'Native test compile failed'}
    & ./target/native-tests/memory-stage-test.exe
    if ($LASTEXITCODE) {throw 'Native test failed'}
    cl /nologo /EHsc /std:c++17 /O2 /MT /Iengine /Fe:target/native-tests/stock-bootstrap-builds-test.exe /Fo:target/native-tests/stock-bootstrap-builds-test.obj tests/stock_bootstrap_builds_test.cpp
    if ($LASTEXITCODE) {throw 'Native test compile failed'}
    & ./target/native-tests/stock-bootstrap-builds-test.exe
    if ($LASTEXITCODE) {throw 'Native test failed'}
} finally {Pop-Location}
