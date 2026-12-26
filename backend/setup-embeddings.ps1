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

$model = Join-Path $assets 'granite-q8.gguf'
$sha = '25155B89638E501AC33495FA278D551D7545E1E2F62722A499BBA1F064C080F2'
if (!(Test-Path -LiteralPath $model) -or (Get-FileHash -LiteralPath $model).Hash -ne $sha) {
    $partial = "$model.partial"
    $url = 'https://huggingface.co/mykor/granite-embedding-97m-multilingual-r2-GGUF/resolve/45ce642d3fab2033d167ec09641a159010f7d9d9/granite-embedding-97M-multilingual-r2-Q8_0.gguf'
    curl.exe --fail --location --retry 3 --output $partial $url
    if ($LASTEXITCODE -ne 0 -or (Get-FileHash -LiteralPath $partial).Hash -ne $sha) {
        throw 'Granite Embedding 97M R2 download or checksum failed.'
    }
    Move-Item -LiteralPath $partial -Destination $model -Force
}

Write-Output "Set GRANITE_LLAMA_DIR=$LlamaDir in backend/.env."