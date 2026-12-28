# ddddocr-rs

官方 [sml2h3/ddddocr](https://github.com/sml2h3/ddddocr) 的纯 Rust + ONNX Runtime（`ort`）移植版本，无需 Python 环境和 OpenCV C++ 依赖。

## 特性

- **OCR 验证码识别**：兼容官方默认模型 `common_old.onnx`、Beta 模型 `common.onnx` 以及 `dddd_trainer` 自定义导出 ONNX 模型。
- **内置官方完整字符表**：编译期直接嵌入 8210 字旧版与 Beta 字符表（`assets/charset_old.json`、`assets/charset_beta.json`），支持 `0~7` 官方预设范围与自定义字符范围过滤（银行图形验证码推荐使用 `--range 6` 仅保留字母与数字）。
- **高精度预处理对齐**：实现与 Pillow 一致的 Rec.601 (`BT.601`) 灰度公式、Lanczos3 缩放、`png_fix` 透明白底合成以及 OpenCV 标度 HSV 颜色过滤。
- **目标检测（YOLOX）**：支持加载 `common_det.onnx` 输出点选验证码目标边界框 `[x1, y1, x2, y2]`。
- **纯 Rust 滑块匹配**：内置透明区域裁剪、Canny 边缘检测、`TM_CCOEFF_NORMED` 模板匹配（`slide_match`）以及像素差值定位（`slide_comparison`）。
- **本机 HTTP 服务**：内置轻量 HTTP API（默认 `127.0.0.1:9898`），自带 CORS 与 Chrome Private Network Access 响应头，可直接对接浏览器插件。

## 目录结构

```text
ddddocr-rs/
├── Cargo.toml
├── assets/
│   ├── charset_old.json        # 官方 8210 字默认字符表
│   └── charset_beta.json       # 官方 8210 字 Beta 字符表
├── scripts/
│   └── download_models.ps1     # 一键下载官方 ONNX 模型
└── src/
    ├── lib.rs                  # 统一入口 DdddOcr 与模型自动寻址
    ├── error.rs                # 统一错误类型
    ├── charset.rs              # 字符表与 0~7 / 自定义范围过滤
    ├── color_filter.rs         # HSV 颜色过滤
    ├── preprocess.rs           # Base64/DataURL 解码、白底合成、缩放与归一化
    ├── ocr.rs                  # OCR 引擎、CTC 解码与概率矩阵
    ├── detection.rs            # YOLOX 目标检测与 NMS
    ├── slide.rs                # 滑块匹配与比对
    ├── server.rs               # 本机 HTTP API 服务
    └── main.rs                 # CLI 与服务入口
```

## 快速开始

### 1. 安装 Rust 工具链（如本机尚未安装）

从 <https://rustup.rs> 安装 Rust（要求 Rust `>= 1.81`，Windows 需带有 MSVC Build Tools）。

### 2. 下载官方 ONNX 模型与 ONNX Runtime 运行库

```powershell
# 下载默认轻量 OCR 模型 common_old.onnx（约 13MB）+ onnxruntime.dll（推荐）
powershell -ExecutionPolicy Bypass -File ./scripts/download_models.ps1

# 或下载全部模型（common_old.onnx + common.onnx + common_det.onnx）+ onnxruntime.dll
powershell -ExecutionPolicy Bypass -File ./scripts/download_models.ps1 -All
```

### 3. 编译与单元测试

```powershell
cargo test
cargo build --release
```

编译完成后，可执行文件位于 `target/release/ddddocr-rs.exe`（运行时会自动查找同目录或 `models/` 目录下的 `onnxruntime.dll` 与 `.onnx` 模型，也可通过 `ORT_DYLIB_PATH` / `DDDDOCR_MODELS_DIR` 指定路径）。

## Windows 图形界面与便携包

在项目根目录用 Windows PowerShell 运行以下命令。若 `models/` 已包含默认模型和运行库，可跳过下载步骤。

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\download_models.ps1
powershell -ExecutionPolicy Bypass -File .\scripts\package_portable.ps1
```

将 `dist/纪念币识码助手-Windows-x64.zip` 发给使用者。解压后双击 `纪念币识码助手.exe`，可查看服务状态并测试本地图片。点击“隐藏到托盘”或关闭窗口可在后台继续运行。点击托盘图标恢复窗口，右键图标可退出。

打包脚本默认从当前 Windows 系统目录收集 x64 C/C++ 运行库，也可用 `-VcRuntimeDir` 指定 Visual Studio 的可再分发 DLL 目录。如需提供 Beta 模型，下载时加 `-All`，打包时加 `-IncludeBeta`。

## 使用方式

### 命令行识别

```powershell
# 识别图形验证码（限制字母+数字，适合银行附加码）
./target/release/ddddocr-rs.exe ocr captcha.png --range 6

# 使用 Beta 模型 + PNG 透明背景修复 + 颜色过滤
./target/release/ddddocr-rs.exe ocr captcha.png --beta --png-fix --colors red,blue

# 目标检测（点选验证码）
./target/release/ddddocr-rs.exe detect click.png

# 滑块缺口匹配
./target/release/ddddocr-rs.exe slide-match slider.png background.png
```

### 启动本机 HTTP 服务（供浏览器插件调用）

```powershell
# 默认监听 http://127.0.0.1:9898，并预设仅识别数字+字母
./target/release/ddddocr-rs.exe serve --range 6
```

接口列表：

- `GET /health`：健康检查
- `GET /status`：查看已加载引擎状态
- `POST /ocr`：
  ```json
  {
    "image": "data:image/png;base64,...",
    "charset_range": 6,
    "png_fix": false,
    "probability": false,
    "colors": []
  }
  ```
- `POST /set-ranges`：动态调整默认字符范围（传 `{"charset_range": 6}` 或 `{}` 清空）
- `POST /detect`：`{"image": "<base64>"}`
- `POST /slide-match`：`{"target_image": "<base64>", "background_image": "<base64>", "simple_target": false}`
- `POST /slide-comparison`：`{"target_image": "<base64>", "background_image": "<base64>"}`

### 作为 Rust 库调用

```rust
use ddddocr_rs::{CharsetRange, DdddOcr, DdddOcrConfig};

let mut ocr = DdddOcr::new(DdddOcrConfig {
    default_range: Some(CharsetRange::Preset(6)),
    ..Default::default()
})?;
let bytes = std::fs::read("captcha.png")?;
let text = ocr.classification(&bytes)?;
println!("{text}");
```
