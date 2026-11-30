$ErrorActionPreference = 'Stop'

if ([Environment]::OSVersion.Platform -ne 'Win32NT' -or $env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
    throw 'Fastino OpenVINO setup requires a Windows x64 PowerShell session.'
}

$assets = Join-Path $PSScriptRoot 'assets'
$runtime = Join-Path $assets 'runtime'
$downloads = Join-Path $assets 'downloads'
New-Item -ItemType Directory -Force -Path $runtime, $downloads, (Join-Path $assets 'model/onnx') | Out-Null

function Get-VerifiedFile([string] $url, [string] $destination, [string] $sha256) {
    if ((Test-Path -LiteralPath $destination -PathType Leaf) -and
        (Get-FileHash -LiteralPath $destination).Hash -eq $sha256) { return }

    $partial = "$destination.partial"
    Write-Host "Downloading $(Split-Path $destination -Leaf)"
    curl.exe --fail --location --retry 3 --continue-at - --output $partial $url
    if ($LASTEXITCODE -ne 0) { throw "Download failed for $destination. Rerun setup to resume it." }
    if ((Get-FileHash -LiteralPath $partial).Hash -ne $sha256) {
        Remove-Item -LiteralPath $partial -Force
        throw "Checksum mismatch for $destination. Rerun setup for a clean download."
    }
    Move-Item -LiteralPath $partial -Destination $destination -Force
}

$revision = '481ad683a5420349c20f7ccc992efd25f9f3b809'
$modelUrl = "https://huggingface.co/DanKau/gliner2.5-multi-v1-onnx/resolve/$revision"
Get-VerifiedFile "$modelUrl/onnx/encoder.onnx" (Join-Path $assets 'model/onnx/encoder.onnx') 'ab5f77ea6df6de0c8e5be3038d3bd55bb2dfe28b37dfbd2b1248cf17c6073579'
Get-VerifiedFile "$modelUrl/onnx/boundary.onnx" (Join-Path $assets 'model/onnx/boundary.onnx') '131f64aa024ea46a991de880562ffc94c02f8fa7886b8afe03c55d927c9e33e2'
Get-VerifiedFile "$modelUrl/tokenizer.json" (Join-Path $assets 'model/tokenizer.json') 'c62446df87ae18ec98b133f8f84fc449a07cc89bbf8ef192a4cb5f9c53777a7a'

$packages = @(
    @{
        Name = 'onnxruntime-1.32.0'
        Url = 'https://files.pythonhosted.org/packages/a9/3e/27039badc39a1b01628b6b40b1ff1bf4a886e6dfb2f311c483606b7c86f7/onnxruntime-1.32.0-cp312-cp312-win_amd64.whl'
        Sha256 = 'efe7456952c243a05a53d5b8732953625144642c2f3989094277f6217f0c0c40'
        Libraries = 'onnxruntime/capi'
    },
    @{
        Name = 'onnxruntime-ep-openvino-1.8.1'
        Url = 'https://files.pythonhosted.org/packages/75/98/224ead07344390258ae0515ed285ba2951e9c1405f4507443a03bb7dd5c7/onnxruntime_ep_openvino-1.8.1-py3-none-win_amd64.whl'
        Sha256 = '1acd878be173b02bb8b953460f2f59b121e5f6e47ebc6aad490c0590cf6718fb'
        Libraries = 'onnxruntime_ep_openvino'
    }
)

foreach ($package in $packages) {
    $archive = Join-Path $downloads "$($package.Name).zip"
    Get-VerifiedFile $package.Url $archive $package.Sha256
    $extracted = Join-Path $downloads $package.Name
    Expand-Archive -LiteralPath $archive -DestinationPath $extracted -Force
    Get-ChildItem -LiteralPath (Join-Path $extracted $package.Libraries) -File |
        Where-Object Extension -In '.dll', '.manifest' |
        Copy-Item -Destination $runtime -Force
}

Write-Host "Fastino assets ready at $assets"
