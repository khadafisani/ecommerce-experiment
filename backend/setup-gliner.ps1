$ErrorActionPreference = 'Stop'

if ([Environment]::OSVersion.Platform -ne 'Win32NT' -or $env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
    throw 'Fastino OpenVINO setup requires a Windows x64 PowerShell session.'
}

$assets = Join-Path $PSScriptRoot 'gliner-assets'
$runtime = Join-Path $assets 'openvino'
$downloads = Join-Path $assets 'downloads'
New-Item -ItemType Directory -Force -Path $runtime, $downloads, (Join-Path $assets 'model/onnx'), (Join-Path $assets 'model/int8') | Out-Null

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
Get-VerifiedFile "$modelUrl/onnx/boundary.onnx" (Join-Path $assets 'model/onnx/boundary.onnx') '131f64aa024ea46a991de880562ffc94c02f8fa7886b8afe03c55d927c9e33e2'
Get-VerifiedFile "$modelUrl/tokenizer.json" (Join-Path $assets 'model/tokenizer.json') 'c62446df87ae18ec98b133f8f84fc449a07cc89bbf8ef192a4cb5f9c53777a7a'

$int8 = 'https://huggingface.co/alanfzc/gliner2.5-multi-v1-int8-ov/resolve/4ec9f002b85bc2d812105861267d141f0d7e86c9'
Get-VerifiedFile "$int8/openvino_model.xml" (Join-Path $assets 'model/int8/openvino_model.xml') '49fc0b71b573a599471fc179a0468fc885b1380d6aad1860e90ac07bf691a327'
Get-VerifiedFile "$int8/openvino_model.bin" (Join-Path $assets 'model/int8/openvino_model.bin') '6f5e34a90baad9679b1fe64d9adeff2bb279a3e2fd73a13d2ec20d45016d8ae0'

$archive = Join-Path $downloads 'openvino-2026.5.0.zip'
$url = 'https://files.pythonhosted.org/packages/c1/29/a59e709be11dfc72622987de1c16889f1efc8196033556acdf2171ad9a78/openvino-2026.5.0-23836-cp315-cp315-win_amd64.whl'
Get-VerifiedFile $url $archive '5de5144b79d3db0578a36a3be23ef099673afcd5bc65fad5a34018420d757c22'
$extracted = Join-Path $downloads 'openvino-2026.5.0'
Expand-Archive -LiteralPath $archive -DestinationPath $extracted -Force
Get-ChildItem -LiteralPath (Join-Path $extracted 'openvino/libs') -Filter '*.dll' -File |
    Copy-Item -Destination $runtime -Force

Write-Host "INT8 GLiNER assets ready at $assets"
