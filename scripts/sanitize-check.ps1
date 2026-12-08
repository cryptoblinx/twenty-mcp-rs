# Fail if likely secrets appear in tracked-looking files. Run before publishing.
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$patterns = @(
    'eyJ[A-Za-z0-9_-]{20,}',
    'sk-[A-Za-z0-9]{10,}',
    'TWENTY_API_KEY\s*=\s*\S+',
    'Bearer\s+[A-Za-z0-9_\-.]{20,}'
)
$files = Get-ChildItem -Path $root -Recurse -File -Include *.rs,*.md,*.toml,*.json,*.yml,*.yaml |
    Where-Object { $_.FullName -notmatch '\\target\\' -and $_.Name -ne 'sanitize-check.ps1' }
$hits = @()
foreach ($f in $files) {
    $text = Get-Content -LiteralPath $f.FullName -Raw -ErrorAction SilentlyContinue
    if (-not $text) { continue }
    foreach ($p in $patterns) {
        if ($text -match $p) {
            # Allow documentation that only names the env var without a value assignment of a real key.
            if ($p -like 'TWENTY_API_KEY*' -and $text -notmatch 'TWENTY_API_KEY\s*=\s*[^<\s"]{8,}') { continue }
            $hits += "$($f.FullName): matched $p"
        }
    }
}
if ($hits.Count) {
    $hits | ForEach-Object { Write-Output $_ }
    exit 1
}
Write-Output "sanitize-check: ok ($($files.Count) files)"
exit 0
