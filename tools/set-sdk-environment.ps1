# Invoked after Developer PowerShell initialization, before compiler checks.
if ($env:VISOR_SDK_PATH) {
    $sdkPins = Get-Content (Join-Path (Split-Path $PSScriptRoot -Parent) 'build-toolchain.json') -Raw | ConvertFrom-Json
    $sdkHeaders = Join-Path $env:VISOR_SDK_PATH "headers/c/Include/$($sdkPins.windows_sdk)"
    $sdkLibs = Join-Path $env:VISOR_SDK_PATH 'libs/c'
    $sdkBin = Join-Path $env:VISOR_SDK_PATH "headers/c/bin/$($sdkPins.windows_sdk)/x64"
    foreach ($required in @("$sdkHeaders/um/Windows.h", "$sdkLibs/um/x64/kernel32.Lib", "$sdkBin/rc.exe")) {
        if (!(Test-Path -LiteralPath $required)) { throw "Pinned SDK file is missing: $required" }
    }
    $env:PATH = "$sdkBin;$env:PATH"
    $env:INCLUDE = "$env:VCToolsInstallDir\include;$sdkHeaders/ucrt;$sdkHeaders/shared;$sdkHeaders/um;$sdkHeaders/winrt;$sdkHeaders/cppwinrt"
    $env:LIB = "$env:VCToolsInstallDir\lib\x64;$sdkLibs/ucrt/x64;$sdkLibs/um/x64"
    $env:WindowsSdkDir = (Join-Path $env:VISOR_SDK_PATH 'headers/c') + '\'
    $env:WindowsSDKVersion = $sdkPins.windows_sdk + '\'
}
