# Run in the DigitalDesign root against release dependencies for the validated system.
param([Parameter(Mandatory)][string]$Chase,
      [Parameter(Mandatory)][string]$Onboard,
      [Parameter(Mandatory)][string]$Output)
$ErrorActionPreference = 'Stop'
$base = 'target/voyager/pvs'
$lib = 'target/release/deps'
function Get-VisibilityLibrary([string]$Name) {
    $files = @(Get-ChildItem -LiteralPath $lib -Filter "lib$Name-*.rlib")
    if (!$files.Count) { throw "Missing release build of $Name" }
    ($files | Sort-Object LastWriteTime -Descending | Select-Object -First 1).FullName
}
$env:OUT_DIR = (Resolve-Path 'target/release/build/gpu-v2-*/out').Path
$env:CARGO_MANIFEST_DIR = (Resolve-Path 'ip/gpu-v2').Path
python -B "$PSScriptRoot/build.py" --instrument
if ($LASTEXITCODE) { throw 'Instrumenting the private model failed' }
rustc --crate-name visibility --crate-type rlib -C opt-level=2 --edition 2021 `
    --extern "audited=$(Get-VisibilityLibrary audited)" `
    --extern "resource_scheduler=$(Get-VisibilityLibrary resource_scheduler)" `
    --extern "rayon=$(Get-VisibilityLibrary rayon)" -L dependency=$lib `
    "$base/src/lib.rs" -o "$base/libvisibility.rlib"
if ($LASTEXITCODE) { throw 'Building the visibility model failed' }
$native = (Get-Content target/release/build/windows_x86_64_msvc-*/output | Select-Object -First 1).Split('=')[-1]
rustc -L "native=$native" --edition 2021 -O "$PSScriptRoot/collect.rs" `
    --extern "cpu_v3_tang_nano_20k=$(Get-VisibilityLibrary cpu_v3_tang_nano_20k)" `
    --extern "visibility=$base/libvisibility.rlib" -L dependency=$lib -o "$base/collect.exe"
if ($LASTEXITCODE) { throw 'Building the collector failed' }
$env:RAYON_NUM_THREADS=4
python -B "$PSScriptRoot/build.py" $Chase $Onboard $Output
if ($LASTEXITCODE) { throw 'Visibility collection failed' }
