param(
    [string] $LlamaDir = 'C:/llama-prism-b12232-f702476-bin-win-vulkan-x64'
)

$ErrorActionPreference = 'Stop'
$assets = Join-Path $PSScriptRoot 'embedding-assets'
New-Item -ItemType Directory -Force $assets | Out-Null

$dll = Join-Path $LlamaDir 'llama.dll'
if (!(Test-Path -LiteralPath $dll) -or
    (Get-FileHash -LiteralPath $dll).Hash -ne 'B11C40A2F15566D0B77EC9812BD911284EE0A1E4CE295D56BE11FEA28E78A061') {
    throw 'Install the Rust-benchmarked Windows x64 Vulkan build prism-b12232-f702476, then pass its directory as -LlamaDir.'
}
$ggml = Join-Path $LlamaDir 'ggml.dll'
if (!(Test-Path -LiteralPath $ggml) -or
    (Get-FileHash -LiteralPath $ggml).Hash -ne 'ED0246C6E74F82FB48CCDD786782BFB37FF03FAF3DD47899CA74E7250835CA1E') {
    throw 'The ggml.dll does not match the Rust-benchmarked Prism Vulkan build.'
}

$model = Join-Path $assets 'harrier-q8.gguf'
$sha = 'FE12F3583DBBB832DEF4CFFEB46C0D0AB49A3288542D5CDBAEB1741315A01B87'
if (!(Test-Path -LiteralPath $model) -or (Get-FileHash -LiteralPath $model).Hash -ne $sha) {
    $partial = "$model.partial"
    $source = Join-Path $PSScriptRoot '../reports/harrier-oss-v1-270m-q8_0-20261229/harrier-oss-v1-270M-Q8_0.gguf'
    if ((Test-Path -LiteralPath $source) -and (Get-FileHash -LiteralPath $source).Hash -eq $sha) {
        Copy-Item -LiteralPath $source -Destination $partial -Force
    } else {
        $url = 'https://huggingface.co/mykor/harrier-oss-v1-270m-GGUF/resolve/fe07a2a15994730f1b8f13943927bc8198bd7fa7/harrier-oss-v1-270M-Q8_0.gguf'
        curl.exe --fail --location --retry 3 --output $partial $url
        if ($LASTEXITCODE -ne 0) {
            throw 'Harrier OSS Q8_0 download failed.'
        }
    }
    if ((Get-FileHash -LiteralPath $partial).Hash -ne $sha) {
        Remove-Item -LiteralPath $partial -Force
        throw 'Harrier OSS Q8_0 checksum failed.'
    }
    Move-Item -LiteralPath $partial -Destination $model -Force
}

Write-Output "Set HARRIER_LLAMA_DIR=$LlamaDir in backend/.env."
Write-Output "Set HARRIER_MODEL_PATH=$model in backend/.env."
