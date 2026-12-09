param(
    [string] $LlamaDir = 'C:/llama-prism-b12232-f702476-bin-win-vulkan-x64'
)

$ErrorActionPreference = 'Stop'
$assets = Join-Path $PSScriptRoot 'embedding-assets'
New-Item -ItemType Directory -Force $assets | Out-Null

$dll = Join-Path $LlamaDir 'llama.dll'
if (!(Test-Path -LiteralPath $dll) -or
    (Get-FileHash -LiteralPath $dll).Hash -ne 'B11C40A2F15566D0B77EC9812BD911284EE0A1E4CE295D56BE11FEA28E78A061') {
    throw 'Install the Windows x64 Vulkan build prism-b12232-f702476, then pass its directory as -LlamaDir.'
}

$model = Join-Path $assets 'gemma-q4.gguf'
$sha = 'F9A53DC2832F2EDBBA8B9835B0E7A94BE279591B3B09F4C7F3C514860010F971'
if (!(Test-Path -LiteralPath $model) -or (Get-FileHash -LiteralPath $model).Hash -ne $sha) {
    $partial = "$model.partial"
    $url = 'https://huggingface.co/yan2026/embeddinggemma-2-GGUF/resolve/main/google-embeddinggemma-2-q4_K_M.gguf'
    curl.exe --fail --location --retry 3 --output $partial $url
    if ($LASTEXITCODE -ne 0 -or (Get-FileHash -LiteralPath $partial).Hash -ne $sha) {
        throw 'EmbeddingGemma 2 download or checksum failed.'
    }
    Move-Item -LiteralPath $partial -Destination $model -Force
}

Write-Output "Set GEMMA_LLAMA_DIR=$LlamaDir in backend/.env."
