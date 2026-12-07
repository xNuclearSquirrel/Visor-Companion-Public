param([string]$InstallPath = 'C:\VisorBuildTools-17.14.31')
$ErrorActionPreference = 'Stop'
# This explicit setup command installs Microsoft build tools, not Companion.
# Normal build.ps1 never installs or updates tools automatically.
if (Test-Path -LiteralPath $InstallPath) { throw 'Choose a new installation directory; existing installations are not modified.' }
$url = 'https://download.visualstudio.microsoft.com/download/pr/d9ce9498-b5ec-4730-a7b2-b0589eab2d27/b25d20faf12653a27421e4209daadfeb81aa44e9339d160541bb806e13e8769a/vs_BuildTools.exe'
$sha = 'b25d20faf12653a27421e4209daadfeb81aa44e9339d160541bb806e13e8769a'
$installer = Join-Path ([IO.Path]::GetTempPath()) ('visor-build-tools-' + [guid]::NewGuid().ToString('N') + '.exe')
Invoke-WebRequest -Uri $url -OutFile $installer
if ((Get-FileHash $installer -Algorithm SHA256).Hash.ToLowerInvariant() -ne $sha) { throw 'Microsoft bootstrapper checksum mismatch.' }
if ((Get-AuthenticodeSignature $installer).Status -ne 'Valid') { throw 'Microsoft bootstrapper signature verification failed.' }
if ($InstallPath.Contains('"')) { throw 'Invalid installation path.' }
$arguments = @('--quiet','--wait','--norestart','--installPath',('"' + $InstallPath + '"'),
    '--add','Microsoft.VisualStudio.Component.VC.Tools.x86.x64',
    '--add','Microsoft.VisualStudio.Component.Windows11SDK.26100')
$process = Start-Process -FilePath $installer -ArgumentList $arguments -WindowStyle Hidden -Wait -PassThru
if ($process.ExitCode -notin @(0,3010)) { throw "Microsoft Build Tools installer failed: $($process.ExitCode)" }
$env:VISOR_VS_PATH = $InstallPath
if ($env:GITHUB_ENV) { "VISOR_VS_PATH=$InstallPath" | Out-File $env:GITHUB_ENV -Encoding utf8 -Append }
Write-Output "Pinned Build Tools installed at $InstallPath. build.ps1 will verify exact tool revisions."
