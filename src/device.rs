// 风扇屏串口下发：USB CDC 虚拟串口，2M 波特率，8N1，DTR
// 控制帧 55 AA | LEN | CMD | PAYLOAD | SUM；实时图像帧 LEN(4) + JPEG + SUM(2)
//
// 时序与报文格式按同款设备（丛林豹星际积木 V4）真机验证过 COM-PROTOCOL.md：
// 先等 500ms 再发 deviceClear；0x06 之后等约 800ms 再发 0x15；
// 0x03 之后等约 500ms 再进入 0x11。
use ffmpeg_next as ffmpeg;
use ffmpeg::{codec, filter, format, frame, media, Rational};
use serialport::{DataBits, Parity, SerialPort, StopBits};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// 同款设备的 USB 厂商号/产品号
const USB_VID: u16 = 0x33C3;
const USB_PIDS: [u16; 2] = [0x7788, 0x7792];
const BAUD: u32 = 2_000_000;

/// 设备回包里的信息
#[derive(Clone, Debug, Default)]
pub struct DeviceInfo {
    pub path: String,
    pub version: f32,
    pub width: u32,
    pub height: u32,
    pub model: String,
    pub region: String,
}

/// 找一块对上 VID/PID 的串口
pub fn find_port() -> Option<String> {
    let ports = serialport::available_ports().ok()?;
    for p in ports {
        if let serialport::SerialPortType::UsbPort(usb) = p.port_type {
            if usb.vid == USB_VID && USB_PIDS.contains(&usb.pid) {
                return Some(p.port_name);
            }
        }
    }
    None
}

/// 控制帧：55 AA | 总长(小端) | 命令 | 负载 | 求和(小端)
pub fn control_frame(cmd: u8, payload: &[u8]) -> Vec<u8> {
    let total = (payload.len() + 7) as u16;
    let mut f = vec![
        0x55,
        0xAA,
        (total & 0xFF) as u8,
        (total >> 8) as u8,
        cmd,
    ];
    f.extend_from_slice(payload);
    let sum = (f.iter().map(|&b| b as u32).sum::<u32>() & 0xFFFF) as u16;
    f.extend_from_slice(&sum.to_le_bytes());
    f
}

/// 实时图像帧：JPEG 长度(4B 小端) | JPEG | 求和(小端)
///
/// 固件 > 2.8 才带 4 字节长度头和 2 字节校验；更老的固件直接发裸 JPEG
pub fn image_frame(jpeg: &[u8], version: f32) -> Vec<u8> {
    if version <= 2.8 {
        return jpeg.to_vec();
    }
    let mut f = (jpeg.len() as u32).to_le_bytes().to_vec();
    f.extend_from_slice(jpeg);
    let sum = (f.iter().map(|&b| b as u32).sum::<u32>() & 0xFFFF) as u16;
    f.extend_from_slice(&sum.to_le_bytes());
    f
}

/// 一个已经打开并初始化好的设备连接
pub struct Session {
    port: Box<dyn SerialPort>,
    pub info: DeviceInfo,
    rx: Vec<u8>,
    finished: bool,
}

impl Session {
    /// 打开串口，跑完 deviceClear + getDeviceInfo + 版本相关的前置命令
    /// + 进入实时模式
    pub fn open(path: &str) -> Result<Session, String> {
        let mut port = serialport::new(path, BAUD)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .timeout(Duration::from_millis(50))
            .open()
            .map_err(|e| format!("打不开串口 {}：{}", path, e))?;
        let _ = port.write_data_terminal_ready(true);

        let mut session = Session {
            port,
            info: DeviceInfo {
                path: path.to_owned(),
                ..Default::default()
            },
            rx: Vec::new(),
            finished: false,
        };

        // deviceClear：官方时序是先等 500ms，再发 EOI 和零长度帧头，最后等 200ms。
        thread::sleep(Duration::from_millis(500));
        session.raw_write(&[0xFF, 0xD9, 0xFF, 0xD9])?;
        session.raw_write(&[0x00, 0x00, 0x00, 0x00])?;
        thread::sleep(Duration::from_millis(200));

        // 0x06 取设备信息
        session.send_control(0x06, &[])?;
        let (_, payload) = session
            .wait_cmd(0x06, Duration::from_millis(1500))
            .ok_or_else(|| "设备没有返回 0x06 信息".to_string())?;
        session.parse_info(&payload);
        if session.info.width == 0 || session.info.height == 0 {
            return Err("设备信息里没有有效分辨率".to_string());
        }
        if session.info.version <= 0.0 {
            return Err("设备信息里没有固件版本".to_string());
        }

        // 版本相关的前置命令：0x06 与 0x15 之间官方约隔 878ms。
        if session.info.version >= 2.8 {
            thread::sleep(Duration::from_millis(800));
            session.send_control(0x15, &[0x00, 0x03])?;
            let _ = session.wait_cmd(0x15, Duration::from_millis(1200));
        }
        if session.info.version >= 4.1 {
            thread::sleep(Duration::from_millis(50));
            session.send_control(0x26, &[0x0A])?;
        }
        // 亮度先按默认值写一次，对齐官方时序：0x03 之后约 500ms 再进实时模式。
        session.send_control(0x03, &[100])?;
        thread::sleep(Duration::from_millis(500));
        session.send_control(0x11, &[])?;

        Ok(session)
    }

    fn raw_write(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.port
            .write_all(bytes)
            .map_err(|e| format!("串口写入失败：{}", e))?;
        self.port
            .flush()
            .map_err(|e| format!("串口刷新失败：{}", e))?;
        Ok(())
    }

    fn send_control(&mut self, cmd: u8, payload: &[u8]) -> Result<(), String> {
        self.raw_write(&control_frame(cmd, payload))
    }

    /// 等到指定命令码的回包；期间丢掉其他迟到帧
    fn wait_cmd(&mut self, cmd: u8, timeout: Duration) -> Option<(u8, Vec<u8>)> {
        let deadline = Instant::now() + timeout;
        loop {
            let (got_cmd, payload) = self.read_frame(deadline)?;
            if got_cmd == cmd {
                return Some((got_cmd, payload));
            }
        }
    }

    /// 从串口流里切出一个完整的 55AA 帧
    fn read_frame(&mut self, deadline: Instant) -> Option<(u8, Vec<u8>)> {
        loop {
            if let Some(frame) = extract_frame(&mut self.rx) {
                return Some(frame);
            }
            if Instant::now() >= deadline {
                return None;
            }
            let mut tmp = [0u8; 512];
            match self.port.read(&mut tmp) {
                Ok(0) => {}
                Ok(n) => self.rx.extend_from_slice(&tmp[..n]),
                Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(_) => return None,
            }
        }
    }

    /// 解析 0x06 的回包：外层是 {"cmd":"info","data":{...}}
    fn parse_info(&mut self, payload: &[u8]) {
        let text = String::from_utf8_lossy(payload);
        let value = serde_json::from_slice::<serde_json::Value>(payload)
            .ok()
            .or_else(|| extract_json(&text));
        let Some(value) = value else {
            return;
        };
        let data = value.get("data").unwrap_or(&value);
        self.info.version = data
            .get("version")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.trim().parse::<f32>().ok())
                    .or_else(|| v.as_f64().map(|x| x as f32))
            })
            .unwrap_or(0.0);
        self.info.width = data.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        self.info.height = data.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        self.info.model = data
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned();
        self.info.region = data
            .get("region")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned();
    }

    /// 发一个 0x11 心跳；画面存续靠它
    pub fn heartbeat(&mut self) {
        let _ = self.send_control(0x11, &[]);
    }

    /// 发一帧 JPEG（按固件版本决定是否加长度头和校验）
    pub fn send_jpeg(&mut self, jpeg: &[u8]) -> bool {
        self.raw_write(&image_frame(jpeg, self.info.version)).is_ok()
    }

    /// 只显示一张静态图：推一帧后靠心跳保持，结束时发 EOI
    pub fn show_still(&mut self, jpeg: &[u8], hold: Duration) -> bool {
        if !self.send_jpeg(jpeg) {
            self.finish();
            return false;
        }
        let start = Instant::now();
        while start.elapsed() < hold {
            thread::sleep(Duration::from_millis(1500));
            self.heartbeat();
        }
        self.finish();
        true
    }

    /// 收尾：停帧、清屏、关屏
    pub fn finish(&mut self) {
        if self.finished {
            return;
        }
        let _ = self.port.write_all(&[0xFF, 0xD9, 0xFF, 0xD9]);
        let _ = self.port.flush();
        self.finished = true;
        thread::sleep(Duration::from_millis(100));
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // 异常路径也要尽量把设备从实时流里带出来
        if !self.finished {
            let _ = self.port.write_all(&[0xFF, 0xD9, 0xFF, 0xD9]);
            let _ = self.port.flush();
        }
    }
}

/// 从缓冲区里切出一个 55AA 控制帧；不完整时保留数据等下一次读取
fn extract_frame(buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    loop {
        let start = match buf
            .windows(2)
            .position(|w| w[0] == 0x55 && w[1] == 0xAA)
        {
            Some(i) => i,
            None => {
                // 没有同步头：保留可能是半个同步头的最后一个字节
                let keep = if buf.last() == Some(&0x55) {
                    Some(0x55)
                } else {
                    None
                };
                buf.clear();
                if let Some(b) = keep {
                    buf.push(b);
                }
                return None;
            }
        };
        if start > 0 {
            buf.drain(..start);
        }
        if buf.len() < 4 {
            return None;
        }
        let len = u16::from_le_bytes([buf[2], buf[3]]) as usize;
        if !(7..=8192).contains(&len) {
            buf.drain(..1);
            continue;
        }
        if buf.len() < len {
            return None;
        }
        let (cmd, payload, sum_ok) = {
            let frame = &buf[..len];
            let calc = (frame[..len - 2]
                .iter()
                .map(|&b| b as u32)
                .sum::<u32>()
                & 0xFFFF) as u16;
            let recv = u16::from_le_bytes([frame[len - 2], frame[len - 1]]);
            (frame[4], frame[5..len - 2].to_vec(), calc == recv)
        };
        if !sum_ok {
            buf.drain(..1);
            continue;
        }
        buf.drain(..len);
        return Some((cmd, payload));
    }
}

/// 从回包里抠出 JSON 对象
fn extract_json(text: &str) -> Option<serde_json::Value> {
    let start = text.find('{')?;
    let mut depth = 0i32;
    for (i, ch) in text[start..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    let slice = &text[start..start + i + 1];
                    return serde_json::from_str(slice).ok();
                }
            }
            _ => {}
        }
    }
    None
}

/// 正在跑的推流
pub struct Pump {
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Pump {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 旋转角度换成 ffmpeg 滤镜片段（0 度返回空串）
fn rotation_filter(deg: u16) -> &'static str {
    match deg % 360 {
        90 => "transpose=1,",
        180 => "hflip,vflip,",
        270 => "transpose=2,",
        _ => "",
    }
}

/// 起一个线程：ffmpeg 出 JPEG，串口整帧推给设备，同时每 1.5 秒发一次 0x11 心跳
#[allow(clippy::too_many_arguments)]
/// 进程内推流：解码 → 裁剪/旋转/缩放 → MJPEG 编码 → 串口
pub fn start_pump(
    mut session: Session,
    src: PathBuf,
    crop: (u32, u32, u32, u32),
    size: (u32, u32),
    start_at: f32,
    fps: u32,
    rotation: u16,
    status: Arc<std::sync::Mutex<String>>,
) -> Result<Pump, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let (ready_tx, ready_rx): (
        std::sync::mpsc::Sender<Result<(), String>>,
        Receiver<Result<(), String>>,
    ) = std::sync::mpsc::channel();

    let handle = thread::spawn(move || {
        let mut reader: Option<PushReader> = None;
        let mut last_hb = Instant::now();
        let mut frames = 0u64;
        let frame_dur = Duration::from_millis(1000 / fps.max(1) as u64);
        let mut next_frame = Instant::now();
        let mut announced = false;

        loop {
            if stop2.load(Ordering::SeqCst) {
                break;
            }
            if last_hb.elapsed() >= Duration::from_millis(1500) {
                session.heartbeat();
                last_hb = Instant::now();
            }
            if reader.is_none() {
                match PushReader::open(&src, crop, size, start_at, fps, rotation) {
                    Ok(r) => {
                        reader = Some(r);
                        if !announced {
                            announced = true;
                            let _ = ready_tx.send(Ok(()));
                        }
                    }
                    Err(e) => {
                        if !announced {
                            let _ = ready_tx.send(Err(e));
                        }
                        session.finish();
                        return;
                    }
                }
            }

            // 按 20 fps 的节奏推帧
            let now = Instant::now();
            if now < next_frame {
                thread::sleep(next_frame - now);
            }
            next_frame = Instant::now() + frame_dur;

            let jpeg = reader.as_mut().and_then(|r| r.next_jpeg());
            match jpeg {
                Some(jpeg) => {
                    if !session.send_jpeg(&jpeg) {
                        session.finish();
                        return;
                    }
                    frames += 1;
                    if frames % 10 == 0 {
                        if let Ok(mut s) = status.lock() {
                            *s = format!("正在推送画面：第 {} 帧", frames);
                        }
                    }
                }
                None => {
                    // 播到结尾：重新打开，实现循环播放
                    reader = None;
                }
            }
        }

        session.finish();
        if let Ok(mut s) = status.lock() {
            *s = format!("已停止推送（共 {} 帧）", frames);
        }
    });

    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(())) => Ok(Pump {
            stop,
            handle: Some(handle),
        }),
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => Ok(Pump {
            stop,
            handle: Some(handle),
        }),
    }
}

/// 一次打开的解码 → 滤镜 → 编码流水线
struct PushReader {
    ictx: format::context::Input,
    decoder: codec::decoder::Video,
    filter_in: filter::Context,
    filter_out: filter::Context,
    graph: filter::Graph,
    encoder: codec::encoder::Video,
    stream_index: usize,
    frame_no: i64,
}

impl PushReader {
    fn open(
        src: &Path,
        crop: (u32, u32, u32, u32),
        size: (u32, u32),
        start_at: f32,
        fps: u32,
        rotation: u16,
    ) -> Result<PushReader, String> {
        let mut ictx = format::input(src).map_err(|e| format!("打开视频失败：{e}"))?;
        let stream = ictx
            .streams()
            .best(media::Type::Video)
            .ok_or_else(|| "没有视频流".to_owned())?;
        let stream_index = stream.index();
        let in_tb = stream.time_base();
        let params = stream.parameters().clone();
        if start_at > 0.001 {
            let ts = (start_at as f64 / f64::from(in_tb)) as i64;
            let _ = ictx.seek(ts, ..ts);
        }
        let mut dec_ctx = codec::context::Context::from_parameters(params)
            .map_err(|e| format!("解码器初始化失败：{e}"))?;
        // 上屏只要 20 fps，限制解码线程能明显降低内存
        dec_ctx.set_threading(codec::threading::Config::count(2));
        let decoder = dec_ctx
            .decoder()
            .video()
            .map_err(|e| format!("视频解码器打开失败：{e}"))?;

        let filter_desc = format!(
            "crop={}:{}:{}:{},{}scale={}:{}:flags=lanczos,fps={},format=yuvj420p",
            crop.0,
            crop.1,
            crop.2,
            crop.3,
            rotation_filter(rotation),
            size.0,
            size.1,
            fps
        );
        let mut graph = filter::Graph::new();
        let pix_fmt = ffmpeg::ffi::AVPixelFormat::from(decoder.format()) as i32;
        let buffer_args = format!(
            "video_size={}x{}:pix_fmt={}:time_base={}/{}:pixel_aspect=1/1",
            decoder.width(),
            decoder.height(),
            pix_fmt,
            in_tb.numerator(),
            in_tb.denominator()
        );
        graph
            .add(
                &filter::find("buffer").ok_or_else(|| "缺少 buffer 滤镜".to_owned())?,
                "in",
                &buffer_args,
            )
            .map_err(|e| format!("滤镜输入失败：{e}"))?;
        graph
            .add(
                &filter::find("buffersink").ok_or_else(|| "缺少 buffersink 滤镜".to_owned())?,
                "out",
                "",
            )
            .map_err(|e| format!("滤镜输出失败：{e}"))?;
        graph
            .output("in", 0)
            .and_then(|p| p.input("out", 0))
            .and_then(|p| p.parse(&filter_desc))
            .map_err(|e| format!("滤镜配置失败：{e}"))?;
        graph
            .validate()
            .map_err(|e| format!("滤镜校验失败：{e}"))?;
        let filter_in = graph.get("in").ok_or_else(|| "滤镜输入不存在".to_owned())?;
        let filter_out = graph.get("out").ok_or_else(|| "滤镜输出不存在".to_owned())?;

        let codec_id = codec::Id::MJPEG;
        let codec = codec::encoder::find(codec_id).ok_or_else(|| "找不到 MJPEG 编码器".to_owned())?;
        let mut enc_ctx = codec::context::Context::new_with_codec(codec);
        // 固定质量模式（q:v = 3，global_quality = 3 * 118），否则默认码率会让画面发糊
        enc_ctx.set_flags(codec::Flags::QSCALE);
        let mut enc = enc_ctx
            .encoder()
            .video()
            .map_err(|e| format!("编码器初始化失败：{e}"))?;
        enc.set_width(size.0);
        enc.set_height(size.1);
        enc.set_format(format::Pixel::YUVJ420P);
        enc.set_frame_rate(Some(Rational(fps as i32, 1)));
        enc.set_time_base(Rational(1, fps as i32));
        let mut quality = ffmpeg::Dictionary::new();
        quality.set("global_quality", &(3 * 118).to_string());
        let encoder = enc
            .open_with(quality)
            .map_err(|e| format!("MJPEG 编码器打开失败：{e}"))?;

        Ok(PushReader {
            ictx,
            decoder,
            filter_in,
            filter_out,
            graph,
            encoder,
            stream_index,
            frame_no: 0,
        })
    }

    fn next_jpeg(&mut self) -> Option<Vec<u8>> {
        loop {
            let mut decoded = frame::Video::empty();
            if self.decoder.receive_frame(&mut decoded).is_ok() {
                if let Some(jpeg) = self.filter_and_encode(&decoded) {
                    return Some(jpeg);
                }
                continue;
            }
            match self.ictx.packets().next() {
                Some((stream, packet)) => {
                    if stream.index() == self.stream_index {
                        let _ = self.decoder.send_packet(&packet);
                    }
                }
                None => {
                    let _ = self.decoder.send_eof();
                    let mut last = frame::Video::empty();
                    while self.decoder.receive_frame(&mut last).is_ok() {
                        if let Some(jpeg) = self.filter_and_encode(&last) {
                            return Some(jpeg);
                        }
                    }
                    let _ = self.encoder.send_eof();
                    let mut packet = ffmpeg::Packet::empty();
                    if self.encoder.receive_packet(&mut packet).is_ok() {
                        return Some(packet.data()?.to_vec());
                    }
                    return None;
                }
            }
        }
    }

    fn filter_and_encode(&mut self, decoded: &frame::Video) -> Option<Vec<u8>> {
        let _ = self.filter_in.source().add(decoded);
        let mut filtered = frame::Video::empty();
        if self.filter_out.sink().frame(&mut filtered).is_err() {
            return None;
        }
        filtered.set_pts(Some(self.frame_no));
        self.frame_no += 1;
        let _ = self.encoder.send_frame(&filtered);
        let mut packet = ffmpeg::Packet::empty();
        if self.encoder.receive_packet(&mut packet).is_ok() {
            Some(packet.data()?.to_vec())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 控制帧自检向量对得上() {
        // 文档给的自检向量：cmd=0x14, payload=[1,10] -> 55 AA 09 00 14 01 0A 27 01
        assert_eq!(
            control_frame(0x14, &[1, 10]),
            vec![0x55, 0xAA, 0x09, 0x00, 0x14, 0x01, 0x0A, 0x27, 0x01]
        );
        // 流程里的几条固定帧
        assert_eq!(
            control_frame(0x06, &[]),
            vec![0x55, 0xAA, 0x07, 0x00, 0x06, 0x0C, 0x01]
        );
        assert_eq!(
            control_frame(0x15, &[0, 3]),
            vec![0x55, 0xAA, 0x09, 0x00, 0x15, 0x00, 0x03, 0x20, 0x01]
        );
        assert_eq!(
            control_frame(0x26, &[10]),
            vec![0x55, 0xAA, 0x08, 0x00, 0x26, 0x0A, 0x37, 0x01]
        );
        assert_eq!(
            control_frame(0x03, &[100]),
            vec![0x55, 0xAA, 0x08, 0x00, 0x03, 0x64, 0x6E, 0x01]
        );
        assert_eq!(
            control_frame(0x11, &[]),
            vec![0x55, 0xAA, 0x07, 0x00, 0x11, 0x17, 0x01]
        );
    }

    #[test]
    fn 图像帧自检向量对得上() {
        // JPEG = AA BB CC -> 03 00 00 00 AA BB CC 34 02
        assert_eq!(
            image_frame(&[0xAA, 0xBB, 0xCC], 4.6),
            vec![0x03, 0x00, 0x00, 0x00, 0xAA, 0xBB, 0xCC, 0x34, 0x02]
        );
        // 老固件直接发裸 JPEG
        assert_eq!(image_frame(&[0xAA, 0xBB, 0xCC], 2.7), vec![0xAA, 0xBB, 0xCC]);
    }

    #[test]
    fn 能从响应里切出控制帧() {
        let mut buf = control_frame(0x14, &[1, 10]);
        assert_eq!(extract_frame(&mut buf), Some((0x14, vec![1, 10])));
        assert!(buf.is_empty());

        // 前面有噪声、后面有粘包也要能切
        let mut buf = vec![0x00, 0x13, 0x55];
        buf.extend_from_slice(&control_frame(0x06, &[]));
        buf.extend_from_slice(&control_frame(0x11, &[]));
        assert_eq!(extract_frame(&mut buf), Some((0x06, vec![])));
        assert_eq!(extract_frame(&mut buf), Some((0x11, vec![])));
    }
}