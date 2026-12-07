param([string]$Destination)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
Push-Location $repo
try {
    $changes = & git status --porcelain --untracked-files=normal
    if ($LASTEXITCODE -or $changes) { throw 'Commit the source tree before running reproducibility checks.' }
    $commit = & git rev-parse HEAD
    if ($LASTEXITCODE) { throw 'No source commit found.' }
    if (!$Destination) { $Destination = Join-Path ([IO.Path]::GetTempPath()) ('visor-repro-' + [guid]::NewGuid().ToString('N')) }
    if (Test-Path -LiteralPath $Destination) { throw 'Destination must be new; no existing files will be overwritten.' }
    New-Item -ItemType Directory -Path $Destination | Out-Null
    $results = @()
    foreach ($name in @('checkout-a','different checkout b')) {
        $checkout = Join-Path $Destination $name
        & git clone --quiet --no-hardlinks --no-local $repo $checkout
        if ($LASTEXITCODE) { throw 'Clone failed.' }
        & git -C $checkout checkout --quiet --detach $commit
        if ($LASTEXITCODE) { throw 'Checkout failed.' }
        & (Join-Path $checkout 'build.ps1')
        $exe = Join-Path $checkout 'target/release/visor-companion.exe'
        $results += [ordered]@{ checkout=$name; sha256=(Get-FileHash $exe -Algorithm SHA256).Hash.ToLowerInvariant(); bytes=(Get-Item $exe).Length }
    }
    $report = [ordered]@{ commit=$commit; builds=$results; identical=($results[0].sha256 -eq $results[1].sha256) }
    $report | ConvertTo-Json -Depth 5 | Set-Content (Join-Path $Destination 'comparison.json') -Encoding utf8
    if (!$report.identical) { throw "Reproducibility failed; evidence retained in $Destination" }
    Write-Output "Identical SHA-256: $($results[0].sha256)"
    Write-Output "Evidence: $Destination"
} finally { Pop-Location }
