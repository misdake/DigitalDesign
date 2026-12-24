$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$sourceFiles = @(& git -C $repoRoot ls-files --cached --others --exclude-standard)
if ($LASTEXITCODE -ne 0) { throw "git ls-files failed" }

$absoluteWindowsPath = [regex]::new(
    '(?i)(?:^|[\s"''=(])(?:\\\\\?\\)?[a-z]:[\\/]',
    [System.Text.RegularExpressions.RegexOptions]::CultureInvariant
)
$legacyName = "g" + "16"
$legacyCpuPath = "cpu_v2::" + $legacyName
$legacyG16 = [regex]::new(
    "(?i)\b$([regex]::Escape($legacyName))\b|$([regex]::Escape($legacyCpuPath))",
    [System.Text.RegularExpressions.RegexOptions]::CultureInvariant
)
$manualBootArray = [regex]::new(
    '(?m)^\s*(?:pub\s+)?const\s+(?:STAGE0_PROGRAM|STAGE1_PROGRAM|FLASH_PACKAGE)\s*:',
    [System.Text.RegularExpressions.RegexOptions]::CultureInvariant
)

$errors = [System.Collections.Generic.List[string]]::new()
Add-Type -AssemblyName System.IO.Compression.FileSystem
foreach ($relativePath in $sourceFiles) {
    $path = Join-Path $repoRoot $relativePath
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { continue }

    $texts = [System.Collections.Generic.List[string]]::new()
    try {
        if ([System.IO.Path]::GetExtension($path) -eq '.wav') {
            $stream = [System.IO.File]::OpenRead($path)
            try {
                $header = [byte[]]::new(12)
                $isWave = $stream.Read($header, 0, 12) -eq 12 -and
                    [System.Text.Encoding]::ASCII.GetString($header, 0, 4) -ceq 'RIFF' -and
                    [System.Text.Encoding]::ASCII.GetString($header, 8, 4) -ceq 'WAVE'
            } finally { $stream.Dispose() }
            # PCM words can resemble source strings. Preserve archived audio bytes.
            # A text file renamed .wav still goes through the normal source checks.
            if (-not $isWave) { $texts.Add([System.IO.File]::ReadAllText($path)) }
        } elseif ([System.IO.Path]::GetExtension($path) -in @('.zip', '.npz')) {
            $zip = [System.IO.Compression.ZipFile]::OpenRead($path)
            try {
                foreach ($entry in $zip.Entries) {
                    $texts.Add($entry.FullName)
                    $reader = [System.IO.StreamReader]::new(
                        $entry.Open(), [System.Text.UTF8Encoding]::new($false, $true), $true)
                    try {
                        # Inspect decoded source entries, rather than random compressed bytes.
                        $decoded = $reader.ReadToEnd()
                        if (-not $decoded.Contains([string][char]0)) { $texts.Add($decoded) }
                    } catch [System.Text.DecoderFallbackException] {
                        # Native mesh/texture entries are binary resources.
                    } finally { $reader.Dispose() }
                }
            } finally { $zip.Dispose() }
        } elseif ([System.IO.Path]::GetExtension($path) -eq '.gz') {
            $file = [System.IO.File]::OpenRead($path)
            try {
                $gzip = [System.IO.Compression.GZipStream]::new(
                    $file, [System.IO.Compression.CompressionMode]::Decompress)
                $reader = [System.IO.StreamReader]::new($gzip)
                try { $texts.Add($reader.ReadToEnd()) }
                finally { $reader.Dispose() }
            } finally { $file.Dispose() }
        } else {
            $texts.Add([System.IO.File]::ReadAllText($path))
        }
    } catch {
        continue
    }

    foreach ($text in $texts) {
        if ($absoluteWindowsPath.IsMatch($text)) {
            $errors.Add("absolute Windows path: $relativePath")
        }
        if ($legacyG16.IsMatch($text)) {
            $errors.Add("legacy CPU V3 predecessor name: $relativePath")
        }
        if ($relativePath -notmatch '^systems/cpu-v3-tang-nano-20k/build\.rs$' -and
            $manualBootArray.IsMatch($text)) {
            $errors.Add("hand-maintained generated boot array: $relativePath")
        }
    }
}

if ($errors.Count -ne 0) {
    throw ($errors -join [Environment]::NewLine)
}

Write-Host "Source hygiene constraints passed."
