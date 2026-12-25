<#
.SYNOPSIS
    Download official ddddocr ONNX models and ONNX Runtime v1.22.0 Windows x64 DLL.
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\download_models.ps1
    powershell -ExecutionPolicy Bypass -File .\scripts\download_models.ps1 -All
#>
param(
    [switch]$All,
    [switch]$Beta,
    [switch]$Det,
    [switch]$SkipRuntime
)

$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
$ModelsDir = Join-Path $Root "models"
New-Item -ItemType Directory -Force -Path $ModelsDir | Out-Null

function Invoke-DownloadWithRetry {
    param(
        [string]$Url,
        [string]$OutFile,
        [int]$MaxRetries = 3
    )
    $TmpFile = "$OutFile.part"
    for ($attempt = 1; $attempt -le $MaxRetries; $attempt++) {
        try {
            if (Test-Path $TmpFile) { Remove-Item -Force $TmpFile }
            Write-Host "[Download $attempt/$MaxRetries] $Url"
            Invoke-WebRequest -Uri $Url -OutFile $TmpFile -UseBasicParsing
            Move-Item -Force $TmpFile $OutFile
            return
        } catch {
            if (Test-Path $TmpFile) { Remove-Item -Force $TmpFile }
            if ($attempt -eq $MaxRetries) { throw }
            Write-Host "[Retry] Download failed, retrying in 2s..."
            Start-Sleep -Seconds 2
        }
    }
}

$BaseUrl = "https://raw.githubusercontent.com/sml2h3/ddddocr/master/ddddocr"
$Files = @("common_old.onnx")

if ($All -or $Beta) {
    $Files += "common.onnx"
}
if ($All -or $Det) {
    $Files += "common_det.onnx"
}

foreach ($File in $Files) {
    $Target = Join-Path $ModelsDir $File
    if ((Test-Path $Target) -and ((Get-Item $Target).Length -gt 1024)) {
        Write-Host "[Skip] Already exists: $Target"
        continue
    }
    Invoke-DownloadWithRetry -Url "$BaseUrl/$File" -OutFile $Target
    $SizeMB = [Math]::Round((Get-Item $Target).Length / 1MB, 2)
    Write-Host "[Done] $File ($SizeMB MB)"
}

if (-not $SkipRuntime) {
    $OrtDll = Join-Path $ModelsDir "onnxruntime.dll"
    if ((Test-Path $OrtDll) -and ((Get-Item $OrtDll).Length -gt 1024)) {
        Write-Host "[Skip] Already exists: $OrtDll"
    } else {
        $OrtVersion = "1.22.0"
        $OrtZipUrl = "https://github.com/microsoft/onnxruntime/releases/download/v$OrtVersion/onnxruntime-win-x64-$OrtVersion.zip"
        $TmpZip = Join-Path $env:TEMP "onnxruntime-win-x64-$OrtVersion.zip"
        $TmpExtract = Join-Path $env:TEMP "onnxruntime-win-x64-$OrtVersion"
        try {
            Invoke-DownloadWithRetry -Url $OrtZipUrl -OutFile $TmpZip
            if (Test-Path $TmpExtract) { Remove-Item -Recurse -Force $TmpExtract }
            Expand-Archive -Path $TmpZip -DestinationPath $TmpExtract -Force
            $FoundDll = Get-ChildItem -Path $TmpExtract -Recurse -Filter "onnxruntime.dll" | Select-Object -First 1
            if (-not $FoundDll) {
                throw "onnxruntime.dll not found inside downloaded archive"
            }
            Copy-Item -Force $FoundDll.FullName $OrtDll
            $SizeMB = [Math]::Round((Get-Item $OrtDll).Length / 1MB, 2)
            Write-Host "[Done] onnxruntime.dll ($SizeMB MB)"
        } finally {
            if (Test-Path $TmpZip) { Remove-Item -Force $TmpZip }
            if (Test-Path $TmpExtract) { Remove-Item -Recurse -Force $TmpExtract }
        }
    }
}

Write-Host "Models & runtime ready in: $ModelsDir"
