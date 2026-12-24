$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$tempRoot = [System.IO.Path]::GetFullPath([System.IO.Path]::GetTempPath())
$fixtureRoot = Join-Path $tempRoot ('source-hygiene-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path (Join-Path $fixtureRoot 'scripts') | Out-Null
Copy-Item -LiteralPath (Join-Path $repoRoot 'scripts/check-source-hygiene.ps1') `
    -Destination (Join-Path $fixtureRoot 'scripts/check-source-hygiene.ps1')

function Check([string[]]$Files, [bool]$Expected) {
    # Exercise the real checker, with a bounded synthetic Git inventory.
    Set-Item function:git -Value ({ $global:LASTEXITCODE = 0; $Files }.GetNewClosure())
    $accepted = $true
    try { & (Join-Path $fixtureRoot 'scripts/check-source-hygiene.ps1') *> $null }
    catch { $accepted = $false }
    if ($accepted -ne $Expected) { throw "Wrong source hygiene outcome: $Files" }
}

try {
    $pathText = ' ' + 'Q' + ':' + [char]92 + 'source'
    $pcm = [System.Text.Encoding]::ASCII.GetBytes($pathText + ' ')
    if ($pcm.Length % 2) { $pcm += [byte]0 }
    $wave = Join-Path $fixtureRoot 'audio.wav'
    $writer = [System.IO.BinaryWriter]::new([System.IO.File]::Create($wave))
    try {
        $writer.Write([System.Text.Encoding]::ASCII.GetBytes('RIFF'))
        $writer.Write([uint32](36 + $pcm.Length))
        $writer.Write([System.Text.Encoding]::ASCII.GetBytes('WAVEfmt '))
        $writer.Write([uint32]16)
        $writer.Write([uint16]1)
        $writer.Write([uint16]1)
        $writer.Write([uint32]48000)
        $writer.Write([uint32]96000)
        $writer.Write([uint16]2)
        $writer.Write([uint16]16)
        $writer.Write([System.Text.Encoding]::ASCII.GetBytes('data'))
        $writer.Write([uint32]$pcm.Length)
        $writer.Write([byte[]]$pcm)
    } finally { $writer.Dispose() }
    Check @('audio.wav') $true
    [System.IO.File]::WriteAllText((Join-Path $fixtureRoot 'path.rs'), $pathText)
    Check @('path.rs') $false
    [System.IO.File]::WriteAllText((Join-Path $fixtureRoot 'text.wav'), $pathText)
    Check @('text.wav') $false
    [System.IO.File]::WriteAllText((Join-Path $fixtureRoot 'legacy.rs'), ('g' + '16'))
    Check @('legacy.rs') $false
    [System.IO.File]::WriteAllText((Join-Path $fixtureRoot 'boot.rs'), 'const STAGE1_PROGRAM: [u16; 1] = [0];')
    Check @('boot.rs') $false
    [System.IO.File]::WriteAllText((Join-Path $fixtureRoot 'plain.rs'), 'fn main() {}')
    Check @('plain.rs') $true
    Write-Output '6 source hygiene contracts passed.'
} finally {
    $resolvedFixture = (Resolve-Path -LiteralPath $fixtureRoot).Path
    $resolvedTemp = (Resolve-Path -LiteralPath $tempRoot).Path.TrimEnd([char]92)
    if (-not $resolvedFixture.StartsWith($resolvedTemp + [char]92, [System.StringComparison]::OrdinalIgnoreCase) `
        -or (Split-Path -Leaf $resolvedFixture) -notmatch '^source-hygiene-[a-f0-9]{32}$') {
        throw 'Refusing cleanup outside the owned temporary fixture'
    }
    Remove-Item -LiteralPath $resolvedFixture -Recurse -Force
}
