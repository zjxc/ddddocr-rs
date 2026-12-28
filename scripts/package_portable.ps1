<#
.SYNOPSIS
    Builds and packages the Windows x64 GUI.
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\package_portable.ps1
#>
param(
    [switch]$IncludeBeta,
    [switch]$SkipBuild,
    [string]$VcRuntimeDir
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Target = 'x86_64-pc-windows-msvc'
$ModelsDir = Join-Path $Root 'models'
$DistRoot = Join-Path $Root 'dist'
$DistDir = Join-Path $DistRoot '纪念币识码助手'
$Zip = Join-Path $DistRoot '纪念币识码助手-Windows-x64.zip'
$GuiExe = Join-Path $Root "target\$Target\release\ddddocr-gui.exe"
$OrtDll = Join-Path $ModelsDir 'onnxruntime.dll'
$OldModel = Join-Path $ModelsDir 'common_old.onnx'
$BetaModel = Join-Path $ModelsDir 'common.onnx'

$ModelFiles = @($OrtDll, $OldModel)
if ($IncludeBeta) { $ModelFiles += $BetaModel }
foreach ($File in $ModelFiles) {
    if (-not (Test-Path -LiteralPath $File -PathType Leaf)) {
        throw "Missing $File. Run scripts/download_models.ps1 (use -All for Beta)."
    }
}

$RuntimeDir = if ($VcRuntimeDir) { $VcRuntimeDir } else { Join-Path $env:SystemRoot 'System32' }
$RuntimeFiles = @()
foreach ($Name in @('msvcp140.dll', 'msvcp140_1.dll', 'vcruntime140.dll', 'vcruntime140_1.dll')) {
    $File = Join-Path $RuntimeDir $Name
    if (-not (Test-Path -LiteralPath $File -PathType Leaf)) {
        throw "Missing $File. Install the Visual C++ 2015-2022 x64 runtime or pass -VcRuntimeDir."
    }
    $RuntimeFiles += $File
}

if (-not $SkipBuild) {
    Push-Location $Root
    try {
        $CargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
        $env:PATH = "$CargoBin;$env:PATH"
        cargo build --release --target $Target --target-dir (Join-Path $Root 'target') --bin ddddocr-gui
        if ($LASTEXITCODE -ne 0) { throw 'Failed to build ddddocr-gui.' }
    } finally {
        Pop-Location
    }
}
if (-not (Test-Path -LiteralPath $GuiExe -PathType Leaf)) { throw "Missing GUI executable: $GuiExe" }

if (Test-Path -LiteralPath $DistDir) { Remove-Item -LiteralPath $DistDir -Recurse -Force }
$DistModels = Join-Path $DistDir 'models'
New-Item -ItemType Directory -Force -Path $DistModels | Out-Null
Copy-Item -LiteralPath $GuiExe -Destination (Join-Path $DistDir '纪念币识码助手.exe')
Copy-Item -LiteralPath $OrtDll -Destination $DistDir
Copy-Item -LiteralPath $OldModel -Destination $DistModels
Copy-Item -LiteralPath (Join-Path $Root 'LICENSE') -Destination $DistDir
if ($IncludeBeta) { Copy-Item -LiteralPath $BetaModel -Destination $DistModels }
foreach ($File in $RuntimeFiles) { Copy-Item -LiteralPath $File -Destination $DistDir }

$Guide = @"
纪念币识码助手（Windows 10/11 x64）

1. 解压整个 ZIP。双击文件夹内的“纪念币识码助手.exe”，等待界面显示“运行中”。
2. 点击“测试图片”可选择本地图片。点击“隐藏到托盘”或关闭窗口，识别服务继续运行。
3. 点击通知区域的托盘图标可以恢复窗口。右键图标可退出程序。

请将程序、DLL 和 models 文件夹放在一起。程序目录已包含所需的 Microsoft Visual C++ 运行库。
"@
Set-Content -LiteralPath (Join-Path $DistDir '使用说明.txt') -Value $Guide -Encoding UTF8
Compress-Archive -LiteralPath $DistDir -DestinationPath $Zip -Force
Write-Host "Portable ZIP: $Zip"
