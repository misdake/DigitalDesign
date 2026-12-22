[CmdletBinding()]
param(
    [ValidateSet('Play', 'Replay')]
    [string] $Mode = 'Play',
    [string] $Snapshot,
    [string] $Tooling,
    [string] $Simulator,
    [string] $Tape,
    [ValidateRange(0, 2147483647)]
    [int] $FreezeSubmit = 0,
    [ValidateRange(0, 2147483647)]
    [int] $Presents = 0,
    [string] $Output
)

$ErrorActionPreference = 'Stop'
if ($FreezeSubmit -and ($Mode -ne 'Replay' -or $Presents)) {
    throw '-FreezeSubmit requires Replay and cannot be combined with -Presents.'
}
if ($Mode -eq 'Replay' -and !$Tape) {
    throw 'Replay requires -Tape PATH.pad.'
}
if ($Mode -eq 'Play' -and $Tape) {
    throw '-Tape requires Replay.'
}

# Windows PowerShell 5.1 sets PSScriptRoot after parameter binding.
if (!$Snapshot) {
    $Snapshot = Join-Path $PSScriptRoot 'snapshot'
}
if (!$Tooling) {
    $Tooling = Join-Path $PSScriptRoot 'tooling'
}
$Snapshot = (Resolve-Path -LiteralPath $Snapshot).Path
$Tooling = (Resolve-Path -LiteralPath $Tooling).Path
if (!$Simulator) {
    $Simulator = Join-Path $Tooling 'cpu-v3-display-sim.exe'
}
$Simulator = (Resolve-Path -LiteralPath $Simulator).Path
$package = Join-Path $Snapshot 'cpu-v3-boot.bin'
$artifactTools = Join-Path $Tooling 'artifact'
foreach ($file in @($package, (Join-Path $Snapshot 'application.build.json'),
        (Join-Path $artifactTools 'application_artifact.py'))) {
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) {
        throw "Missing required file: $file"
    }
}
if ($Mode -eq 'Replay') {
    $Tape = (Resolve-Path -LiteralPath $Tape).Path
}
if (!$Output) {
    $Output = "target/tankracer-runs/$Mode-" + (Get-Date -Format 'yyyyMMdd-HHmmss-fff')
}
$Output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
if (Test-Path -LiteralPath $Output) {
    throw "Choose a new run directory: $Output"
}

$simArgs = @('--tankracer', '--package', $package, '--artifact', $Snapshot,
    '--out-dir', $Output, '--raster-threads', '8')
if ($Mode -eq 'Play') {
    $simArgs += @('--record-tankracer', '--gpu-mode', 'parallel', '--paced',
        '--wall-seconds', '600', '--frames', '42000', '--max-cpu-steps', '12000000000')
    if (!$Presents) {
        $simArgs += @('--window', '--keyboard', '--xinput-slot', '0')
    }
} else {
    $simArgs += @('--replay-tankracer', $Tape, '--gpu-mode', 'serial',
        '--frames', '20000', '--max-cpu-steps', '6000000000')
    if ($FreezeSubmit) {
        $simArgs += @('--freeze-submit', "$FreezeSubmit")
    }
}
if ($Presents) {
    $simArgs += @('--stop-after-present', "$Presents")
}

$previousPath = $env:Path
$previousArtifactTools = $env:CPU_V3_ARTIFACT_TOOLS
try {
    $python = Join-Path $Tooling 'python'
    if (Test-Path -LiteralPath (Join-Path $python 'python.exe') -PathType Leaf) {
        $env:Path = $python + [IO.Path]::PathSeparator + $previousPath
    }
    $null = Get-Command python -CommandType Application
    $env:CPU_V3_ARTIFACT_TOOLS = $artifactTools
    & $Simulator @simArgs
    exit $LASTEXITCODE
} finally {
    $env:Path = $previousPath
    $env:CPU_V3_ARTIFACT_TOOLS = $previousArtifactTools
}
