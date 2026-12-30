# Deep Sea Shark

给 **丛林豹 · 星际积木 V4 屏显风扇** 写的轻量版上屏工具（Rust + egui）。
只做一件事：**在视频里拖一个圆，把圆里的画面实时显示到风扇的 LCD 上**，方案可以存起来随时切换。

> 这是一个**非官方**的第三方实现，和风扇厂商没有任何关系，也不包含厂商的任何素材或代码。

![界面截图](docs/screenshot.png)

## 功能

- **导入视频或图片**：点「＋ 导入视频」，或直接把文件拖进窗口
- **圆形选区**：视频上拖一个圆，选中的范围就是上屏内容；拖圆移动、拖边缘或滚轮缩放，选区不会跑出画面
- **自动上屏**：选中方案就自动开始推流，不用再点「开始上屏」；按官方同款串口协议把裁好的 JPEG 推到风扇屏（2 Mbps CDC 串口，初始化 + 每 1.5 秒心跳）
- **屏幕预览**：右边直接显示风扇屏最终看到的样子，圆屏的四个角自动涂黑
- **旋转**：0° / 90° / 180° / 270°
- **方案保存**：每个方案记住视频、圆形选区、起始时间和旋转，点卡片切换；关掉软件再开还是上次那个
- **导出视频**：需要文件时，可以导出成 MJPEG / 25 fps / 最长 5 秒的 mp4
- **缩到后台省内存**：最小化或点 × 时关闭界面（释放窗口与 GUI 内存），推流转交后台静默继续；点托盘图标「显示窗口」或再次启动程序恢复界面，「退出」才真的结束
- **单实例**：重复打开只会把已有窗口叫回前台，不会跑出第二个程序
- **开机自启动**：左侧「开机自动启动」勾选后写入当前用户的启动项（带 `--autostart` 参数），开机后自动上屏、不显示窗口；取消勾选即删除

## 环境要求

- Windows 10 / 11（64 位）
- **FFmpeg 已静态链接进程序**，无需安装，也不会在运行时启动额外的 ffmpeg 进程；程序不需要任何外部文件
- 风扇屏插在电脑上，系统里能看到 `USB\VID_33C3&PID_7788` 或 `PID_7792`

## 编译

因为 FFmpeg 是静态链接进程序的，发布版需要用 GNU 工具链构建：

1. 安装 Rust 工具链：`rustup toolchain install stable-x86_64-pc-windows-gnu`（项目自带的 `rust-toolchain.toml` 会使用它）。
2. 准备 MSYS2 编译环境：需要 `gcc`、`nasm`、`pkg-config` 和 `clang`（提供 libclang，供 bindgen 生成绑定）。
3. 准备静态版 FFmpeg（`libavcodec / libavformat / libavfilter / libswscale / libswresample / libavdevice / libavutil` 的 `.a` 库和 `.pc` 文件）。可以用 MSYS2 的 UCRT64 工具链从 FFmpeg 源码以 `--disable-shared --enable-static` 编译；至少需要 h264/hevc/vp9/av1/mjpeg 解码、mjpeg 编码、mov/matroska/avi 解封装、mp4/image2pipe 封装，以及 crop/scale/transpose/fps/format 滤镜。
4. 设置环境变量后编译：

```powershell
$env:FFMPEG_DIR      = "C:\path\to\ffmpeg-static"          # FFmpeg 静态库前缀目录
$env:PKG_CONFIG_PATH = "$env:FFMPEG_DIR\lib\pkgconfig"
$env:LIBCLANG_PATH   = "C:\path\to\msys2\ucrt64\bin"       # libclang.dll 所在目录
$env:PATH            = "C:\path\to\msys2\ucrt64\bin;C:\path\to\msys2\usr\bin;$env:PATH"
cargo build --release
```

产物是 `target\release\jungle-leopard-display-lean.exe`，单文件、不依赖 DLL，体积约 15 MB。

`vendor/ffmpeg-sys-next` 是 ffmpeg-sys-next 9.1.1 的本地副本，只加了一处 Bindgen 类型屏蔽（`__tile*`），用于兼容新版 FFmpeg 头文件。

为了少占内存，编译配置做了这几件事：

- 只启用 OpenGL（glow）后端，不带 wgpu / D3D12 那套
- `lto = "fat"`、`codegen-units = 1`、`opt-level = "s"`、`panic = "abort"`、`strip`
- 中文字体优先用体积最小的 `simhei.ttf`（9 MB，而不是 19 MB 的微软雅黑）
- 预览只解码当前一帧（播放 320 px 宽、暂停 640 px 宽），旧帧立刻丢掉

想顺手跑一下自检：

```powershell
cargo test
```

## 使用

1. 「＋ 导入视频」选一段视频
2. 拖动画面上的圆圈选中要显示的范围，右上看「屏幕预览」
3. 选择底部方案卡片即可自动上屏——程序会找风扇屏的串口，初始化后持续推画面，不需要再点按钮
4. 关窗口或最小化会关闭界面、释放界面内存，推流转到后台继续；再次双击程序或点托盘「显示窗口」可以恢复界面；托盘菜单「退出」才结束

开机自启动会以 `--autostart` 参数运行：自动上屏上次选择的方案、不显示窗口，只留托盘；设备没插好时每 3 秒自动重连一次。再次双击程序会把窗口叫回来。

> **提示**：如果点击左下角（通知区）图标打不开页面，请重新点击 exe 才能打开页面。

方案存在 `%APPDATA%\JungleLeopardDisplayLean\schemes.json`，删掉就等于恢复出厂。

## 设备协议（已实现）

| 项 | 值 |
| --- | --- |
| 设备 | `VID 0x33C3` / `PID 0x7788`（公版）、`0x7792`（丛林豹） |
| 串口 | 2 000 000 波特，8N1，DTR 开 |
| 控制帧 | `55 AA | 总长(2B 小端) | 命令 | 负载 | 校验(2B 小端)`，总长 = 负载 + 7 |
| 图像帧 | `JPEG 长度(4B 小端) | JPEG | 校验(2B 小端)`，校验含长度头 |
| 初始化 | deviceClear（`FF D9 FF D9` → `00 00 00 00`）→ `0x06` 取型号/固件/宽高 → 固件 ≥ 2.8 发 `0x15 [0,3]` → ≥ 4.1 发 `0x26 [0A]` → `0x03 [亮度]` → `0x11` 进实时模式 |
| 心跳 | 每 1500 ms 发一次 `0x11`，停了画面几秒内熄灭 |
| JPEG | baseline、4:2:0（`-pix_fmt yuvj420p`），固定质量 `q:v 3`；上屏输出为设备上报宽高的 2 倍（V4 是 720×720，固件会缩放到 360×360 物理屏显示，比直接 360 更清晰） |

协议细节与信息来源见 [`MECHANICS.md`](MECHANICS.md)。

## 目录结构

```
src/main.rs      界面、圆形选区、方案切换、托盘、后台静默模式
src/device.rs    串口协议：找设备、初始化、推 JPEG、心跳、单帧测试工具
src/media.rs     进程内 FFmpeg：探测、解码预览帧、上屏编码、导出视频
src/schemes.rs   方案的保存与读取
src/instance.rs  单实例锁、窗口隐藏/显示辅助
src/autostart.rs 开机自启动（当前用户 Run 注册表项）
src/tray.rs      右下角托盘图标与菜单
src/bin/v4_probe.rs  真机单帧测试（推一张 JPEG 并保持若干秒）
samples/demo.mp4     自带的示例动画（程序第一次打开时用）
vendor/ffmpeg-sys-next  ffmpeg-sys-next 9.1.1 本地副本（含一处类型屏蔽补丁）
```

## 已知限制

- 左下角（通知区）图标有时点击打不开页面，此时重新点击 exe 即可打开页面
- 只支持 JPEG 那一条实时路径，SPI 屏的 RGB565 路径没做
- 没做亮度调节（协议里 `0x03` 固定发 100）、固件升级、灯效、风扇控制
- 帧率固定 20 fps，静态画面够用，动态内容会有轻微卡顿
- 只在 V4（360×360）上验证过，其它型号请自测

## 许可

[MIT](LICENSE)