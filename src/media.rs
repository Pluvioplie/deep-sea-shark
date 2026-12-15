// 视频与图片处理：进程内调用静态链接的 FFmpeg
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use ffmpeg_next as ffmpeg;
use ffmpeg::{codec, filter, format, frame, media, software, Rational};

/// 视频基本信息
#[derive(Clone, Copy, Debug, Default)]
pub struct MediaInfo {
    pub width: u32,
    pub height: u32,
    pub duration: f64,
    pub fps: f64,
}

/// 读取视频宽高、时长、帧率
pub fn probe(path: &Path) -> Option<MediaInfo> {
    // 限制探测读取量，避免打开大视频时读入过多数据
    let mut opts = ffmpeg::Dictionary::new();
    opts.set("probesize", "2097152");
    opts.set("analyzeduration", "2000000");
    let ictx = format::input_with_dictionary(path, opts).ok()?;
    let stream = ictx.streams().best(media::Type::Video)?;
    let params = stream.parameters().clone();
    let time_base = stream.time_base();
    let avg_rate = stream.avg_frame_rate();
    let stream_duration = stream.duration() as f64 * f64::from(time_base);
    let container_duration = ictx.duration() as f64 / ffmpeg::ffi::AV_TIME_BASE as f64;

    // 直接用流参数里的宽高，不必打开解码器（省掉探测阶段创建的线程与缓冲）
    let (width, height) = unsafe {
        let p = params.as_ptr();
        ((*p).width as u32, (*p).height as u32)
    };
    if width == 0 || height == 0 {
        return None;
    }
    let fps = {
        let v = f64::from(avg_rate);
        if v > 0.0 {
            v
        } else {
            25.0
        }
    };
    let duration = if stream_duration > 0.0 {
        stream_duration
    } else {
        container_duration
    };
    Some(MediaInfo {
        width,
        height,
        duration,
        fps,
    })
}

/// 解码出来的一帧
pub struct FrameMsg {
    pub rgba: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub time: f64,
}

enum Cmd {
    Seek(f64),
    Playing(bool),
    Stop,
}

/// 后台解码线程：同一时间只保留一帧，播放时按帧率取帧
pub struct Decoder {
    tx: Sender<Cmd>,
    rx: Receiver<FrameMsg>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Decoder {
    pub fn start(path: PathBuf, info: MediaInfo) -> Decoder {
        let (cmdx, cmdr) = channel::<Cmd>();
        let (framex, framer) = channel::<FrameMsg>();
        let handle = thread::spawn(move || {
            decode_loop(path, info, cmdr, framex);
        });
        Decoder {
            tx: cmdx,
            rx: framer,
            handle: Some(handle),
        }
    }

    pub fn seek(&self, t: f64) {
        let _ = self.tx.send(Cmd::Seek(t));
    }

    pub fn set_playing(&self, playing: bool) {
        let _ = self.tx.send(Cmd::Playing(playing));
    }

    pub fn poll(&self) -> Option<FrameMsg> {
        let mut latest = None;
        while let Ok(f) = self.rx.try_recv() {
            latest = Some(f);
        }
        latest
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// 预览尺寸：播放时 320 宽，暂停时 640 宽，不放大原始视频
fn preview_size(info: MediaInfo, playing: bool) -> (usize, usize) {
    let target = if playing { 320 } else { 640 };
    let native = if info.width > 0 {
        info.width as usize
    } else {
        target
    };
    let mut w = target.min(native);
    if w % 2 != 0 {
        w -= 1;
    }
    if w < 2 {
        w = 2;
    }
    let aspect = if info.width > 0 {
        info.height as f64 / info.width as f64
    } else {
        9.0 / 20.0
    };
    let mut h = (w as f64 * aspect / 2.0).round() as usize * 2;
    if h < 2 {
        h = 2;
    }
    (w, h)
}

fn decode_loop(
    path: PathBuf,
    info: MediaInfo,
    rx: Receiver<Cmd>,
    tx: Sender<FrameMsg>,
) {
    let mut playing = false;
    let mut want_frame = true;
    let mut time = 0.0f64;
    let mut reader: Option<Reader> = None;
    let mut last_emit = Instant::now();

    loop {
        loop {
            match rx.try_recv() {
                Ok(Cmd::Seek(t)) => {
                    time = t.max(0.0);
                    want_frame = true;
                    reader = None;
                }
                Ok(Cmd::Playing(p)) => {
                    playing = p;
                    want_frame = true;
                    reader = None;
                }
                Ok(Cmd::Stop) => return,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }

        if reader.is_none() && (want_frame || playing) {
            let (w, h) = preview_size(info, playing);
            reader = Reader::open(&path, time, w, h);
            if reader.is_none() {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
        }

        match reader.as_mut() {
            Some(r) => {
                // 播放时按 20 fps 节流
                if playing {
                    let elapsed = last_emit.elapsed();
                    let step = Duration::from_millis(50);
                    if elapsed < step {
                        thread::sleep(step - elapsed);
                    }
                }
                let (w, h) = preview_size(info, playing);
                match r.next_rgba() {
                    Some(rgba) => {
                        let _ = tx.send(FrameMsg {
                            rgba,
                            width: w,
                            height: h,
                            time,
                        });
                        want_frame = false;
                        last_emit = Instant::now();
                        if playing {
                            time += 1.0 / 20.0;
                            if info.duration > 0.0 && time >= info.duration - 0.02 {
                                time = 0.0;
                                reader = None;
                            }
                        } else {
                            reader = None;
                        }
                    }
                    None => {
                        reader = None;
                        if playing {
                            time = 0.0;
                        } else {
                            thread::sleep(Duration::from_millis(20));
                        }
                    }
                }
            }
            None => {
                thread::sleep(Duration::from_millis(12));
            }
        }
    }
}

/// 一次打开的视频读取器（保持解码器状态，连续播放用）
struct Reader {
    ictx: format::context::Input,
    decoder: codec::decoder::Video,
    scaler: software::scaling::Context,
    stream_index: usize,
    out_w: usize,
    out_h: usize,
}

impl Reader {
    fn open(path: &Path, time: f64, out_w: usize, out_h: usize) -> Option<Reader> {
        let mut ictx = format::input(path).ok()?;
        let stream = ictx.streams().best(media::Type::Video)?;
        let stream_index = stream.index();
        let time_base = stream.time_base();
        let params = stream.parameters().clone();
        if time > 0.001 {
            let ts = (time / f64::from(time_base)) as i64;
            let _ = ictx.seek(ts, ..ts);
        }
        let mut ctx = codec::context::Context::from_parameters(params).ok()?;
        // 限制解码线程，20 fps 的预览不需要开满所有核心
        ctx.set_threading(codec::threading::Config::count(2));
        let decoder = ctx.decoder().video().ok()?;
        let scaler = software::scaling::Context::get(
            decoder.format(),
            decoder.width(),
            decoder.height(),
            format::Pixel::RGBA,
            out_w as u32,
            out_h as u32,
            software::scaling::Flags::BILINEAR,
        )
        .ok()?;
        Some(Reader {
            ictx,
            decoder,
            scaler,
            stream_index,
            out_w,
            out_h,
        })
    }

    fn next_rgba(&mut self) -> Option<Vec<u8>> {
        loop {
            let mut decoded = frame::Video::empty();
            if self.decoder.receive_frame(&mut decoded).is_ok() {
                let mut rgba = frame::Video::empty();
                self.scaler.run(&decoded, &mut rgba).ok()?;
                return Some(repack_rgba(&rgba, self.out_w, self.out_h));
            }
            match self.ictx.packets().next() {
                Some((stream, packet)) => {
                    if stream.index() == self.stream_index {
                        let _ = self.decoder.send_packet(&packet);
                    }
                }
                None => {
                    let _ = self.decoder.send_eof();
                    let mut decoded = frame::Video::empty();
                    if self.decoder.receive_frame(&mut decoded).is_ok() {
                        let mut rgba = frame::Video::empty();
                        self.scaler.run(&decoded, &mut rgba).ok()?;
                        return Some(repack_rgba(&rgba, self.out_w, self.out_h));
                    }
                    return None;
                }
            }
        }
    }
}

/// RGBA 帧按行去掉对齐填充
fn repack_rgba(f: &frame::Video, w: usize, h: usize) -> Vec<u8> {
    let stride = f.stride(0);
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let start = y * stride;
        out.extend_from_slice(&f.data(0)[start..start + w * 4]);
    }
    out
}

/// 导出成风扇屏用的视频：按圆形选区裁成正方形，再缩放成屏幕尺寸
#[allow(clippy::too_many_arguments)]
pub fn export_video(
    src: &Path,
    dst: &Path,
    info: MediaInfo,
    cx: f32,
    cy: f32,
    r: f32,
    t0: f32,
    max_duration: f32,
    screen_w: u32,
    screen_h: u32,
    fill_cover: bool,
    rotation: u16,
) -> Result<(), String> {
    let (side, _, x, y) = crop_box(info, cx, cy, r);
    let rot = rotation_filter(rotation);

    let total = if info.duration > 0.0 {
        info.duration - t0 as f64
    } else {
        max_duration as f64
    };
    let dur = (max_duration as f64).min(total.max(0.05));

    // 铺满：裁成正方形后拉伸铺满屏幕；完整：按短边缩成正方形并补黑边
    let filter_desc = if fill_cover {
        format!(
            "crop={}:{}:{}:{},{}scale={}:{}:flags=lanczos,fps=25,format=yuvj420p",
            side, side, x, y, rot, screen_w, screen_h
        )
    } else {
        let mut s = screen_w.min(screen_h);
        if s % 2 != 0 {
            s -= 1;
        }
        if s < 2 {
            s = 2;
        }
        format!(
            "crop={}:{}:{}:{},{}scale={}:{}:flags=lanczos,fps=25,format=yuvj420p,pad={}:{}:(ow-iw)/2:(oh-ih)/2:black",
            side, side, x, y, rot, s, s, screen_w, screen_h
        )
    };

    let mut ictx = format::input(src).map_err(|e| format!("打开视频失败：{e}"))?;
    let stream = ictx
        .streams()
        .best(media::Type::Video)
        .ok_or_else(|| "没有视频流".to_owned())?;
    let stream_index = stream.index();
    let in_tb = stream.time_base();
    let params = stream.parameters().clone();
    if t0 > 0.001 {
        let ts = (t0 as f64 / f64::from(in_tb)) as i64;
        let _ = ictx.seek(ts, ..ts);
    }
    let mut decoder = codec::context::Context::from_parameters(params)
        .map_err(|e| format!("解码器初始化失败：{e}"))?
        .decoder()
        .video()
        .map_err(|e| format!("视频解码器打开失败：{e}"))?;

    // 滤镜图：buffer → 裁剪/旋转/缩放/帧率/像素格式 → buffersink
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
    graph.validate().map_err(|e| format!("滤镜校验失败：{e}"))?;
    let mut filter_in = graph.get("in").ok_or_else(|| "滤镜输入不存在".to_owned())?;
    let mut filter_out = graph.get("out").ok_or_else(|| "滤镜输出不存在".to_owned())?;

    // MJPEG 编码器（固定质量 q:v = 3，与上屏一致）
    let codec_id = codec::Id::MJPEG;
    let codec = codec::encoder::find(codec_id).ok_or_else(|| "找不到 MJPEG 编码器".to_owned())?;
    let mut enc_ctx = codec::context::Context::new_with_codec(codec);
    enc_ctx.set_flags(codec::Flags::QSCALE);
    let mut encoder = enc_ctx
        .encoder()
        .video()
        .map_err(|e| format!("编码器初始化失败：{e}"))?;
    encoder.set_width(screen_w);
    encoder.set_height(screen_h);
    encoder.set_format(format::Pixel::YUVJ420P);
    encoder.set_frame_rate(Some(Rational(25, 1)));
    encoder.set_time_base(Rational(1, 25));
    let mut quality = ffmpeg::Dictionary::new();
    quality.set("global_quality", &(3 * 118).to_string());
    let mut encoder = encoder
        .open_with(quality)
        .map_err(|e| format!("MJPEG 编码器打开失败：{e}"))?;

    // 输出 mp4
    let mut octx = format::output(dst).map_err(|e| format!("创建输出失败：{e}"))?;
    let ost_index = {
        let mut ost = octx
            .add_stream(codec::encoder::find(codec_id).ok_or_else(|| "找不到输出编码器".to_owned())?)
            .map_err(|e| format!("创建输出流失败：{e}"))?;
        ost.set_parameters(&encoder);
        ost.index()
    };
    octx.write_header().map_err(|e| format!("写文件头失败：{e}"))?;
    // 写头之后流的时基才是最终值
    let out_tb = octx
        .stream(ost_index)
        .map(|s| s.time_base())
        .unwrap_or(Rational(1, 25));

    let t_end = t0 as f64 + dur;
    let mut frame_no = 0i64;
    let mut written = 0i64;
    let mut finished = false;

    'decode: for (stream, packet) in ictx.packets() {
        if stream.index() != stream_index {
            continue;
        }
        let _ = decoder.send_packet(&packet);
        let mut decoded = frame::Video::empty();
        while decoder.receive_frame(&mut decoded).is_ok() {
            let ts = decoded.timestamp().unwrap_or(0) as f64 * f64::from(in_tb);
            if ts < t0 as f64 - 0.02 {
                continue;
            }
            if ts > t_end {
                finished = true;
                break 'decode;
            }
            let _ = filter_in.source().add(&decoded);
            let mut filtered = frame::Video::empty();
            while filter_out.sink().frame(&mut filtered).is_ok() {
                // 统一按 25 fps 的帧序号打时间戳，保证导出时长正确
                filtered.set_pts(Some(frame_no));
                frame_no += 1;
                let _ = encoder.send_frame(&filtered);
                let mut out_packet = ffmpeg::Packet::empty();
                while encoder.receive_packet(&mut out_packet).is_ok() {
                    out_packet.set_stream(ost_index);
                    out_packet.rescale_ts(Rational(1, 25), out_tb);
                    out_packet
                        .write_interleaved(&mut octx)
                        .map_err(|e| format!("写入视频失败：{e}"))?;
                    written += 1;
                }
            }
        }
    }

    // 冲洗滤波器与编码器
    if !finished && written == 0 {
        let _ = octx.write_trailer();
        return Err("没有导出任何帧".to_owned());
    }
    let _ = filter_in.source().add(&frame::Video::empty());
    let mut filtered = frame::Video::empty();
    while filter_out.sink().frame(&mut filtered).is_ok() {
        filtered.set_pts(Some(frame_no));
        frame_no += 1;
        let _ = encoder.send_frame(&filtered);
    }
    let _ = encoder.send_eof();
    let mut out_packet = ffmpeg::Packet::empty();
    while encoder.receive_packet(&mut out_packet).is_ok() {
        out_packet.set_stream(ost_index);
        out_packet.rescale_ts(Rational(1, 25), out_tb);
        let _ = out_packet.write_interleaved(&mut octx);
    }
    octx.write_trailer().map_err(|e| format!("写文件尾失败：{e}"))?;
    Ok(())
}

/// 读取图片成 RGBA（宽度限制在 640 以内，避免大图全尺寸占内存）
pub fn load_image(path: &Path) -> Option<(usize, usize, Vec<u8>)> {
    let img = image::open(path).ok()?;
    let img = if img.width() > 640 {
        img.resize(640, u32::MAX, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
    Some((w, h, rgba.into_raw()))
}

/// 旋转角度换成 ffmpeg 滤镜片段（0 度返回空串）
pub fn rotation_filter(deg: u16) -> &'static str {
    match deg % 360 {
        90 => "transpose=1,",
        180 => "hflip,vflip,",
        270 => "transpose=2,",
        _ => "",
    }
}

/// 圆形选区换算成裁切框（偶数尺寸，且不超出画面）
pub fn crop_box(info: MediaInfo, cx: f32, cy: f32, r: f32) -> (u32, u32, u32, u32) {
    let vw = info.width as f32;
    let vh = info.height as f32;
    let min_dim = vw.min(vh);
    let mut side = (2.0 * r * min_dim).round().max(16.0).min(min_dim);
    side = ((side as i64) / 2 * 2) as f32;
    let x = (cx * vw - side / 2.0).round().clamp(0.0, vw - side);
    let y = (cy * vh - side / 2.0).round().clamp(0.0, vh - side);
    (side as u32, side as u32, x as u32, y as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Option<(PathBuf, PathBuf)> {
        // 用环境变量 TEST_VIDEO 指定测试视频（未设置时跳过相关测试）
        let src = std::env::var_os("TEST_VIDEO")
            .map(PathBuf::from)
            .filter(|p| p.is_file())?;
        let dst = std::env::temp_dir().join("jungle_export_test.mp4");
        Some((src, dst))
    }

    #[test]
    fn export_demo() {
        let Some((src, dst)) = sample() else {
            return;
        };
        ffmpeg::init().ok();
        let info = probe(&src).expect("读不到视频信息");
        let (w, h) = (360u32, 360u32);
        export_video(&src, &dst, info, 0.5, 0.5, 0.3, 0.0, 2.0, w, h, true, 0)
            .expect("导出屏幕视频失败");
        assert!(dst.is_file(), "没有生成导出文件");
    }

    #[test]
    fn probe_demo() {
        let Some((src, _)) = sample() else {
            return;
        };
        ffmpeg::init().ok();
        let info = probe(&src).expect("读不到视频信息");
        assert!(info.width > 0 && info.height > 0);
    }

    #[test]
    fn decode_one_frame() {
        let Some((src, _)) = sample() else {
            return;
        };
        ffmpeg::init().ok();
        let info = probe(&src).expect("读不到视频信息");
        let mut reader = Reader::open(&src, 0.0, 320, (320.0 * info.height as f64 / info.width as f64) as usize)
            .expect("打不开解码器");
        assert!(reader.next_rgba().is_some());
    }
}