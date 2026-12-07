param([string]$SdkPath = (Join-Path $env:LOCALAPPDATA 'VisorBuildTools\sdk-10.0.26100.7175'))
$ErrorActionPreference = 'Stop'
if (Test-Path -LiteralPath $SdkPath) { throw 'SDK destination must be new; existing files will not be overwritten.' }
New-Item -ItemType Directory -Path $SdkPath | Out-Null
$packages = @(
    @{id='microsoft.windows.sdk.cpp'; folder='headers'; sha='49a5cf3dac64864d939a11412345052f9a1279ab425f1f36109bab879a1d7044'},
    @{id='microsoft.windows.sdk.cpp.x64'; folder='libs'; sha='4622e5673d2a21bdbe1a858efeffbec7fdc4db4de11182cb4ab922e1db32ce75'}
)
foreach ($package in $packages) {
    $archive = Join-Path $SdkPath ($package.id + '.nupkg')
    $url = "https://api.nuget.org/v3-flatcontainer/$($package.id)/10.0.26100.7175/$($package.id).10.0.26100.7175.nupkg"
    Invoke-WebRequest -Uri $url -OutFile $archive
    if ((Get-FileHash $archive -Algorithm SHA256).Hash.ToLowerInvariant() -ne $package.sha) { throw 'Microsoft SDK package checksum mismatch.' }
    [IO.Compression.ZipFile]::ExtractToDirectory($archive, (Join-Path $SdkPath $package.folder))
}
$env:VISOR_SDK_PATH = (Resolve-Path $SdkPath).Path
if ($env:GITHUB_ENV) { "VISOR_SDK_PATH=$env:VISOR_SDK_PATH" | Out-File $env:GITHUB_ENV -Encoding utf8 -Append }
Write-Output "Pinned SDK extracted to $env:VISOR_SDK_PATH; the system-wide SDK was not changed."
