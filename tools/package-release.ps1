param([string]$CiRunUrl = '')
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
Push-Location $repo
try {
    $changes = & git status --porcelain --untracked-files=normal
    if ($LASTEXITCODE -or $changes) { throw 'Release packaging requires a clean committed source tree.' }
    $commit = & git rev-parse HEAD
    if ($LASTEXITCODE) { throw 'Source commit unavailable.' }
    $version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "([0-9]+\.[0-9]+\.[0-9]+)"').Groups[1].Value
    if (!$version) { throw 'Release version unavailable.' }
    $exe = Join-Path $repo 'target/release/visor-companion.exe'
    $metadata = (Get-Item $exe).VersionInfo
    if ($metadata.ProductVersion -ne $version -or $metadata.FileVersion -ne $version) { throw 'EXE version does not match the source version.' }
    $output = Join-Path $repo "target/package/windows-v$version"
    if (Test-Path -LiteralPath $output) { throw 'Package already exists; inspect it instead of overwriting release files.' }
    New-Item -ItemType Directory -Path $output | Out-Null
    Copy-Item -LiteralPath $exe -Destination (Join-Path $output 'visor-companion.exe')
    $sha = (Get-FileHash $exe -Algorithm SHA256).Hash.ToLowerInvariant()
    $size = (Get-Item $exe).Length
    $descriptor = [ordered]@{schema=1;version=$version;file='visor-companion.exe';size=$size;sha256=$sha}
    $build = [ordered]@{schema=1;version=$version;source_commit=$commit;target='x86_64-pc-windows-msvc';sha256=$sha;size=$size;signed=$false;ci_run=$CiRunUrl;toolchain=(Get-Content build-toolchain.json -Raw | ConvertFrom-Json)}
    $utf8 = [Text.UTF8Encoding]::new($false)
    [IO.File]::WriteAllText((Join-Path $output 'release.json'), (($descriptor | ConvertTo-Json -Depth 6) + "`n"), $utf8)
    [IO.File]::WriteAllText((Join-Path $output 'build-info.json'), (($build | ConvertTo-Json -Depth 6) + "`n"), $utf8)
    Copy-Item -LiteralPath build-toolchain.json -Destination $output
    Copy-Item -LiteralPath LICENSE -Destination (Join-Path $output 'LICENSE.txt')
    $noticeFiles = @('vendor/libusb-win32/INTEGRATION.md','vendor/libusb-win32/COPYING_LGPL.txt','vendor/libusb-win32/COPYING_GPL.txt','vendor/nlohmann/UPSTREAM.md','vendor/nlohmann/LICENSE.MIT')
    $notices = foreach ($file in $noticeFiles) { "`n=== $file ===`n"; Get-Content $file -Raw }
    [IO.File]::WriteAllText((Join-Path $output 'VENDORED-NOTICES.txt'), ($notices -join "`n"), $utf8)
    $pins = Get-Content build-toolchain.json -Raw | ConvertFrom-Json
    $rustupRoot = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
    $cargo = @("$rustupRoot/toolchains/$($pins.rust)-x86_64-pc-windows-msvc/bin/cargo.exe", "$rustupRoot/toolchains/stable-x86_64-pc-windows-msvc/bin/cargo.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (!$cargo) { throw 'Pinned Cargo is required to collect dependency notices.' }
    $dependencyMetadata = & $cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Could not enumerate locked dependency notices.' }
    $licenseStage = Join-Path $repo "target/package-licenses/windows-v$version"
    if (Test-Path -LiteralPath $licenseStage) { throw 'License staging directory already exists; inspect before repackaging.' }
    New-Item -ItemType Directory -Path $licenseStage | Out-Null
    $licenseIndex = foreach ($package in $dependencyMetadata.packages) {
        $directory = Split-Path $package.manifest_path -Parent
        $packageDirectory = Join-Path $licenseStage ($package.name + '-' + $package.version)
        $files = @(Get-ChildItem -LiteralPath $directory -File | Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|NOTICE)([._-].*)?$' })
        if ($package.license_file) {
            $explicit = [IO.Path]::GetFullPath((Join-Path $directory $package.license_file))
            if (!$explicit.StartsWith(([IO.Path]::GetFullPath($directory) + [IO.Path]::DirectorySeparatorChar),[StringComparison]::OrdinalIgnoreCase)) { throw 'Dependency license path leaves its package.' }
            $files += Get-Item -LiteralPath $explicit
        }
        $files = @($files | Sort-Object FullName -Unique)
        if ($files.Count) {
            New-Item -ItemType Directory -Path $packageDirectory | Out-Null
            foreach ($file in $files) { Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $packageDirectory $file.Name) }
        }
        [ordered]@{name=$package.name;version=$package.version;license=$package.license;notices=@($files | ForEach-Object Name)}
    }
    [IO.File]::WriteAllText((Join-Path $licenseStage 'dependencies.json'), (($licenseIndex | ConvertTo-Json -Depth 6) + "`n"), $utf8)
    Compress-Archive -Path (Join-Path $licenseStage '*') -DestinationPath (Join-Path $output 'DEPENDENCY-LICENSES.zip')
    $checksums = foreach ($file in (Get-ChildItem -LiteralPath $output -File | Sort-Object Name)) {
        (Get-FileHash $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant() + '  ' + $file.Name
    }
    [IO.File]::WriteAllText((Join-Path $output 'SHA256SUMS.txt'), (($checksums -join "`n") + "`n"), $utf8)
    Write-Output "Package: $output"
    Write-Output "Source: $commit"
    Write-Output "SHA-256: $sha"
} finally { Pop-Location }
