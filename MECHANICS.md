# 精简版里用到的数值，以及它们是从原程序的哪里看出来的

原程序是 Electron 应用：界面在 `resources/app.asar` 的 `ui/Jungle_Leopard_Display/dist/*.js` 里，
干活的是主进程的 `resources/main/util/*.jsc`（bytenode 编译过的 V8 字节码，读不出源码），
屏幕动画素材在 `resources/main/media/upload/image/`，设备和画质档位在 `resources/main/region.json`。

## 真机串口协议（同款设备的第三方实现，真机验证过）

来源：同款设备（丛林豹 星际积木 V4 屏显风扇）第三方项目的 `COM-PROTOCOL.md`，官方 v1.0.87 抓包时序。

| 项 | 值 |
| --- | --- |
| VID / PID | `0x33C3` / `0x7788`（公版）、`0x7792`（丛林豹） |
| 传输 | USB CDC 虚拟串口，`2000000` 波特，8N1，DTR=true |
| 控制帧 | `55 AA | LEN(2,小端) | CMD | PAYLOAD | SUM(2,小端)`，LEN = 负载 + 7 |
| 实时图像帧 | `LEN(4,小端) | JPEG | SUM(2,小端)`（固件 > 2.8），LEN 只数 JPEG 字节 |
| 初始化 | deviceClear（`FF D9 FF D9` → 500ms → `00 00 00 00` → 200ms）→ `0x06` → ≥2.8 发 `0x15 [0,3]` → ≥4.1 发 `0x26 [0A]` → `0x03 [亮度]` → `0x11` |
| 心跳 | 每 1500ms 发一次 `0x11`，画面存续靠它 |
| 收尾 | 停帧泵/心跳 → `FF D9 FF D9` → 关闭串口 |

自检向量（已写成单元测试 `device::tests`）：

```
0x14 [01 0A] -> 55 AA 09 00 14 01 0A 27 01
0x06 []      -> 55 AA 07 00 06 0C 01
0x15 [00 03] -> 55 AA 09 00 15 00 03 20 01
0x26 [0A]    -> 55 AA 08 00 26 0A 37 01
0x03 [64]    -> 55 AA 08 00 03 64 6E 01
0x11 []      -> 55 AA 07 00 11 17 01
JPEG AA BB CC -> 03 00 00 00 AA BB CC 34 02
```

图像要求：baseline JPEG、4:2:0（ffmpeg 必须写 `-pix_fmt yuvj420p`）、尺寸等于 `0x06` 返回的宽高（V4 是 360×360）。
实测本机 ffmpeg 输出：`mjpeg 360×360 yuvj420p`，符合要求。

精简版实现：`src/device.rs`
- `find_port()` 按 VID/PID 找串口，`Session::open()` 跑完整个初始化时序
- `start_pump()` 用 ffmpeg 按圆形选区裁切、缩放到设备尺寸、20fps 出 JPEG 流，
  切出整帧后按 `LEN4+JPEG+SUM2` 连续写，中途每 1.5 秒补一次 `0x11` 心跳
- 找不到串口设备时，退回「把窗口摆到那块 USB 显示器上」的方式

## 风扇屏在 Windows 里就是一块 USB 显示器（驱动里拆出来的规则）

`resources/main/SDK/ingenic_display_driver/ingenic_display_driver.inf`：`Class = Display`、`ClassGuid {4D36E968-…}`，
匹配 `USB\VID_A108&PID_AD10`（纯显示）、`AD11`（显示+HID）、`AD12/AD13`（显示+声卡）、`AD16`（显示+WinUSB）、
`AD20/AD21`（显示+usbip）。也就是屏幕由 UMDF 显示驱动接管，在系统里就是一块额外的显示器。

驱动 `ingenic_display_driver.dll` 里解析设备描述符的函数 **sub_18020c370（0x18020c370）** 已经反编译，
它把 USB 描述符拆成下面这些字段（字符串可在 0x181143050 一带找到）：

| 描述符 | 含义 | 地址 |
| --- | --- | --- |
| `resolution descriptor abnormal` / `resolution_info width = %d, height = %d, sync = %d` | 分辨率由设备自己上报，可能有多档 | 0x181143050 |
| `support mjpeg, support fmt = %d` | 支持 MJPEG | 0x181143088 附近 |
| `support h264, support fmt = %d` | 支持 H.264 | 同上 |
| `min width = %d, min height = %d` / `max width = %d, max height = %d` | 宽高上下限 | 同上 |
| `max_transfer = %d` | 单次传输上限 | 同上 |
| `rotate_angle = %d` | 屏幕旋转角 | 同上 |

结论：**分辨率不是写死的，是屏幕自己报的**。所以精简版上屏时先找尺寸正好等于屏幕尺寸的显示器，
找不到就把最小的那块非主显示器当成风扇屏、按它的真实分辨率显示，再按它的位置把窗口摆上去。
导出仍用 MJPEG（驱动明确支持 MJPEG 与 H.264）。`rotate_angle` 原程序里有「旋转」按钮，精简版暂未做。

## 风扇屏真实尺寸：360×360 圆形

原程序的「屏幕显示」页里：中间一块黑色方形里是一个**圆形**的屏幕预览，
下面写着 `360X360`；左侧设备类别是「风冷 → 星际积木V4 LCD」。也就是说这台风扇的屏幕是 360×360 的圆屏。

所以精简版默认屏幕尺寸是 **360×360**，预览按圆形画（圆外涂黑），方形以外的尺寸仍可在界面里改。

## 屏幕与动画格式（实测得出）

对原程序自带的那段开机动画做 ffprobe：

```
文件：resources/main/media/upload/image/video12_667_boot_572x1272_q10_25fps.mp4
编码：mjpeg (Baseline)，yuvj420p，572x1272，25 fps
时长：5.00 秒，码率 5907 kb/s，封装 mp4（Lavf61.7.100 / Lavc61.19.101 mjpeg）
```

所以原程序的动画是 **MP4 容器 + MJPEG 编码 + 25 帧每秒**，文件名里的 `572x1272`、`q10`、`25fps`
正好对应分辨率、质量和帧率。这段素材是另一款 572×1272 设备（竖屏）用的；精简版导出统一用 MJPEG / 25fps，
分辨率取界面里的屏幕尺寸（默认 360×360，也可切到 572×1272）。

## 时长上限 5 秒

`resources/main/i18n/zhCN.json` 第 177 行：

```json
"animationDurationTitle": "视频时长超过限制",
"animationDurationContent": "视频超过5秒，将自动使用前5秒内容。是否继续？"
```

精简版把它做成导出时长上限（界面右下显示「最长 5 秒」）。

## 按设备尺寸裁剪

`zhCN.json` 第 180 行：

```json
"animationConfirmContent": "将按设备尺寸 {{width}}×{{height}} 裁剪并覆盖当前动画，是否继续？"
```

原程序是**矩形**裁剪框（界面里叫「显示框」，`home.displayFrame`），按用户要求精简版把选区改成**圆形**。

## 设备画质档位（原程序 region.json）

```json
"fanCoolDevice_v4":   { "highPerformance": {"maxSize": 30,  "liveRate": 25},
                        "balanced":        {"maxSize": 60,  "liveRate": 30},
                        "highQuality":     {"maxSize": 80,  "liveRate": 60} },
"waterCoolDevice_v1": { "highPerformance": {"maxSize": 120, "liveRate": 60},
                        "balanced":        {"maxSize": 150, "liveRate": 60},
                        "highQuality":     {"maxSize": 200, "liveRate": 60} }
```

精简版只保留「视频上屏」这一条，没有做画质档位，所以这组数值没有实现在界面里，仅作记录。

## 旋转

设备描述符里的 `rotate_angle`（0/90/180/270）在界面里做成「旋转」四个选项：
预览用旋转后的贴图，推流和导出用 ffmpeg `transpose=1` / `hflip,vflip` / `transpose=2` 对应 90/180/270 度。

## 界面配色（取自前端 CSS）

`layouts__home.chunk.css` / `p__screenDisplay__index.chunk.css` 里出现最多的颜色：
`#1d2025`、`#27262b`（深灰底）、`#1382CE` / `#148ac4` / `#0088ff`（蓝色主色）。

## 精简版自己的取值（原程序里没有直接对应）

| 项目 | 取值 | 说明 |
| --- | --- | --- |
| 圆形选区默认半径 | 短边的 0.30 | 自己定的起始值，用户拖动/滚轮调整 |
| 圆形选区范围 | 短边的 0.05 ~ 0.75 | 防止选到画面外 |
| 预览解码宽度 | 播放时 400 px，暂停时 760 px | 只解一帧，控制内存 |
| 播放预览帧率 | 20 fps | 预览用，导出仍是 25 fps |
| 导出质量 | `-q:v 3`（MJPEG） | 原程序文件名写的是 q10，具体参数在字节码里看不到，按高质量估 |
| 画面填充 | 铺满（默认）/ 完整 | 圆形选区裁成正方形后怎么放进屏幕 |