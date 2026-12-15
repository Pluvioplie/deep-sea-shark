// 丛林豹风扇屏幕精简版
// 只保留三件事：导入视频、用圆形框选屏幕要显示的部分、方案随时保存切换
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod device;
mod instance;
mod media;
mod schemes;
#[cfg(target_os = "windows")]
mod tray;

use eframe::egui;
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use media::{Decoder, MediaInfo};
use schemes::{Scheme, Store};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

const ACCENT: Color32 = Color32::from_rgb(0x6F, 0xB7, 0xE8);
const BG_NAV: Color32 = Color32::from_rgb(0x14, 0x14, 0x14);
const BG_MAIN: Color32 = Color32::from_rgb(0x1B, 0x1B, 0x1B);
const BG_CARD: Color32 = Color32::from_rgb(0x24, 0x24, 0x24);
const BG_CANVAS: Color32 = Color32::from_rgb(0x10, 0x10, 0x10);
const LINE: Color32 = Color32::from_rgb(0x33, 0x33, 0x33);
const TEXT_DIM: Color32 = Color32::from_rgb(0x8A, 0x8A, 0x8A);
const TEXT_MAIN: Color32 = Color32::from_rgb(0xEC, 0xEC, 0xEC);
const PILL: Color32 = Color32::from_rgb(0xF2, 0xF2, 0xF2);
/// 上屏输出尺寸相对设备上报尺寸的倍数（固件会缩放到物理屏，2 倍用于试验更细的图源）
const LCD_SCALE: u32 = 2;

/// 从界面切到后台模式时转交的推流线程（不中断正在进行的推送）
static STASHED_PUMP: Mutex<Option<device::Pump>> = Mutex::new(None);
/// 本次退出 GUI 是否因为要切到后台模式（最小化/收进托盘）
static SWITCH_TO_BACKGROUND: AtomicBool = AtomicBool::new(false);

fn main() -> eframe::Result<()> {
    // 单实例：拿不到锁说明已有实例在跑
    let instance_lock = match instance::acquire() {
        Some(lock) => lock,
        None => {
            // 有窗口就把窗口叫回前台；后台静默实例没有窗口，发标志让它切回界面
            instance::focus_existing();
            instance::request_show();
            return Ok(());
        }
    };
    let mut screenshot: Option<PathBuf> = None;
    let mut open_with: Option<PathBuf> = None;
    let mut auto_lcd = false;
    let mut silent = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--lcd" {
            // 打开就直接上屏，适合做快捷方式
            auto_lcd = true;
        } else if a == "--autostart" {
            // 开机自启：自动上屏当前方案，并且不显示窗口
            auto_lcd = true;
            silent = true;
        } else if a == "--silent" {
            // 只隐藏窗口
            silent = true;
        } else if a == "--screenshot" {
            screenshot = args.next().map(PathBuf::from);
        } else if let Some(rest) = a.strip_prefix("--screenshot=") {
            screenshot = Some(PathBuf::from(rest));
        } else if a.starts_with('-') {
            // 其他参数先忽略
        } else {
            // 命令行直接给一个视频文件，就等于导入它
            open_with = Some(PathBuf::from(a));
        }
    }

    if silent && screenshot.is_none() {
        // 开机自启的静默模式：不创建窗口和 GUI，直接后台推流 + 托盘
        return run_background(instance_lock);
    }

    let shot = screenshot.clone();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1180.0, 720.0])
        .with_min_inner_size([980.0, 620.0])
        .with_taskbar(true)
        .with_title("Deep Sea Shark");
    // 窗口与任务栏图标（黑色系）
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/app_icon.png")) {
        viewport = viewport.with_icon(icon);
    }
    if shot.is_some() {
        // 截图检查时不抢焦点，并放在其他窗口后面
        viewport = viewport.with_active(false);
        #[cfg(target_os = "windows")]
        {
            viewport = viewport.with_window_level(egui::viewport::WindowLevel::AlwaysOnBottom);
        }
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let result = eframe::run_native(
        "Deep Sea Shark",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, shot.clone(), open_with.clone(), auto_lcd, silent)))),
    );
    if SWITCH_TO_BACKGROUND.swap(false, Ordering::SeqCst) {
        // 最小化/收进托盘：界面已关闭，转后台模式继续推流
        return run_background(instance_lock);
    }
    result
}

/// 开机自启的静默模式：不创建窗口和 GUI，直接后台推流 + 托盘
#[cfg(target_os = "windows")]
fn run_background(lock: instance::InstanceLock) -> eframe::Result<()> {
    // 刚从界面切过来时，清一次工作集，把不再使用的 GUI 页面换出内存
    unsafe {
        use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0);
    }
    let _ = ffmpeg_next::init();
    if autostart::is_enabled() {
        autostart::set_enabled(true);
    }
    let (store, _) = Store::load_with_flag();
    let Some(scheme) = store.active_scheme().cloned() else {
        return Ok(());
    };
    let src = PathBuf::from(&scheme.path);
    let Some(info) = media::probe(&src) else {
        return Ok(());
    };
    let crop = media::crop_box(info, scheme.cx, scheme.cy, scheme.r);
    let rotation = store.rotation;
    let fallback = (store.screen_w, store.screen_h);
    let status_shared: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let tray = tray::init();
    let mut lock = Some(lock);
    // 从界面切过来时接住正在进行的推流，避免中断
    let mut pump: Option<device::Pump> = STASHED_PUMP
        .lock()
        .ok()
        .and_then(|mut g| g.take());
    let mut connecting: Option<Receiver<Result<(device::Pump, device::DeviceInfo), String>>> = None;
    let mut last_attempt: Option<std::time::Instant> = None;

    // 切回带窗口的界面：释放实例锁并启动一个 GUI 实例
    let show_window = |lock: &mut Option<instance::InstanceLock>,
                       pump: &mut Option<device::Pump>| {
        drop(lock.take());
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).spawn();
        }
        if let Some(mut p) = pump.take() {
            p.stop();
        }
    };

    loop {
        // 托盘菜单
        if let Some(t) = &tray {
            tray::poll(t);
            if t.show.swap(false, Ordering::SeqCst) {
                show_window(&mut lock, &mut pump);
                return Ok(());
            }
            if t.quit.swap(false, Ordering::SeqCst) {
                break;
            }
        }
        // 再启动一次程序（或点托盘显示窗口）时切回界面
        if instance::take_show_request() {
            show_window(&mut lock, &mut pump);
            return Ok(());
        }

        // 后台连接结果
        if let Some(rx) = &connecting {
            match rx.try_recv() {
                Ok(Ok((p, _info))) => {
                    pump = Some(p);
                    connecting = None;
                }
                Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    connecting = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        // 没在推流就每 3 秒找一次设备
        if pump.is_none() && connecting.is_none() {
            let due = last_attempt
                .map(|t| t.elapsed() >= std::time::Duration::from_secs(3))
                .unwrap_or(true);
            if due {
                last_attempt = Some(std::time::Instant::now());
                if let Some(port) = device::find_port() {
                    let (tx, rx) = std::sync::mpsc::channel();
                    connecting = Some(rx);
                    let src2 = src.clone();
                    let status2 = status_shared.clone();
                    let start_at = scheme.start;
                    std::thread::spawn(move || {
                        let res = device::Session::open(&port).and_then(|session| {
                            let info = session.info.clone();
                            let (w, h) = if info.width > 0 && info.height > 0 {
                                (info.width * LCD_SCALE, info.height * LCD_SCALE)
                            } else {
                                (fallback.0 * LCD_SCALE, fallback.1 * LCD_SCALE)
                            };
                            device::start_pump(
                                session,
                                src2,
                                crop,
                                (w, h),
                                start_at,
                                20,
                                rotation,
                                status2,
                            )
                            .map(|p| (p, info))
                        });
                        let _ = tx.send(res);
                    });
                }
            }
        }

        std::thread::sleep(std::time::Duration::from_millis(200));
    }

    if let Some(mut p) = pump.take() {
        p.stop();
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn run_background(_lock: instance::InstanceLock) -> eframe::Result<()> {
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum DragMode {
    None,
    Move,
    Resize,
}

struct App {
    ctx: egui::Context,
    store: Store,

    decoder: Option<Decoder>,
    texture: Option<egui::TextureHandle>,
    tex_size: (usize, usize),
    info: Option<MediaInfo>,
    is_image: bool,
    playing: bool,
    time: f64,

    drag: DragMode,
    status: String,
    dirty: bool,
    save_timer: f32,

    exporting: bool,
    export_rx: Option<Receiver<Result<PathBuf, String>>>,

    screenshot: Option<PathBuf>,
    frames: u32,
    shot_requested: bool,
    shot_done: Arc<AtomicBool>,

    max_duration: f32,

    /// 串口推流（只往风扇屏的 LCD 上推，不碰电脑屏幕）
    pump: Option<device::Pump>,
    device_info: Option<device::DeviceInfo>,
    status_shared: Arc<Mutex<String>>,
    /// 正在后台连接设备
    connecting: Option<Receiver<Result<(device::Pump, device::DeviceInfo), String>>>,
    /// 启动后自动上屏（--lcd）
    pending_lcd: bool,
    /// 静默模式（--autostart）：不显示窗口，没连上设备时定时重试
    silent: bool,
    silent_hidden: bool,
    /// 窗口当前是否隐藏（静默启动或收进托盘），隐藏时停掉预览解码器省内存
    window_hidden: bool,
    title_set: bool,
    auto_retry: Option<std::time::Instant>,
    /// 截图检查时要真的关掉；平时点 × 只是缩到任务栏
    allow_close: bool,
    /// 右下角通知区图标
    #[cfg(target_os = "windows")]
    tray: Option<tray::Tray>,
    /// 开机自动启动（写入当前用户 Run 注册表项）
    autostart: bool,
}

fn cjk_font() -> Option<Vec<u8>> {
    // 按体积从小到大找：字体整个会被读进内存，simhei 比微软雅黑小一半
    for p in [
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\msyhl.ttc",
        r"C:\Windows\Fonts\Deng.ttf",
        r"C:\Windows\Fonts\msyh.ttc",
    ] {
        if let Ok(b) = std::fs::read(p) {
            return Some(b);
        }
    }
    None
}

fn install_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    if let Some(data) = cjk_font() {
        let name = "cjk".to_owned();
        fonts
            .font_data
            .insert(name.clone(), Arc::new(egui::FontData::from_owned(data)));
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, name.clone());
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push(name);
    }
    ctx.set_fonts(fonts);

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_MAIN;
    visuals.window_fill = BG_CARD;
    visuals.extreme_bg_color = BG_CANVAS;
    visuals.faint_bg_color = BG_CARD;
    visuals.override_text_color = Some(TEXT_MAIN);
    visuals.widgets.noninteractive.bg_fill = BG_MAIN;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    visuals.widgets.inactive.bg_fill = BG_CARD;
    visuals.widgets.inactive.weak_bg_fill = BG_CARD;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(0x30, 0x30, 0x30);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x55, 0x55, 0x55));
    visuals.widgets.active.bg_fill = Color32::from_rgb(0x3A, 0x3A, 0x3A);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x70, 0x70, 0x70));
    visuals.selection.bg_fill = Color32::from_rgb(0x3A, 0x3A, 0x3A);
    visuals.selection.stroke = Stroke::new(1.0, PILL);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);
    ctx.set_visuals(visuals);

    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(14.0, 7.0);
        style.text_styles.insert(
            egui::TextStyle::Body,
            egui::FontId::new(13.5, egui::FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Button,
            egui::FontId::new(13.5, egui::FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Small,
            egui::FontId::new(11.5, egui::FontFamily::Proportional),
        );
    });
}

impl App {
    fn new(
        cc: &eframe::CreationContext<'_>,
        screenshot: Option<PathBuf>,
        open_with: Option<PathBuf>,
        auto_lcd: bool,
        silent: bool,
    ) -> Self {
        install_style(&cc.egui_ctx);
        let (store, first_run) = Store::load_with_flag();
        // 有已选方案就自动上屏，不再需要手动点按钮
        let has_scheme = store.active_scheme().is_some();
        let mut app = App {
            ctx: cc.egui_ctx.clone(),
            store,
            decoder: None,
            texture: None,
            tex_size: (0, 0),
            info: None,
            is_image: false,
            playing: false,
            time: 0.0,
            drag: DragMode::None,
            status: String::new(),
            dirty: false,
            save_timer: 0.0,
            exporting: false,
            export_rx: None,
            screenshot,
            frames: 0,
            shot_requested: false,
            shot_done: Arc::new(AtomicBool::new(false)),
            max_duration: 5.0,
            pump: None,
            device_info: None,
            status_shared: Arc::new(Mutex::new(String::new())),
            connecting: None,
            pending_lcd: auto_lcd || has_scheme,
            silent,
            silent_hidden: false,
            window_hidden: silent,
            title_set: false,
            auto_retry: None,
            allow_close: false,
            #[cfg(target_os = "windows")]
            tray: tray::init(),
            autostart: autostart::is_enabled(),
        };
        if app.store.active_scheme().is_some() {
            app.load_active();
        }
        if app.autostart {
            // 升级旧的自启动项：确保命令行带上 --autostart
            autostart::set_enabled(true);
        }
        if silent {
            // 静默启动：窗口创建后直接隐藏（egui 的 Visible 命令在首帧不一定生效）
            instance::hide_window();
        }
        if let Some(p) = open_with {
            if p.is_file() {
                app.import_file(p);
            }
        } else if first_run && app.store.schemes.is_empty() {
            // 第一次打开时装一个自带的小示例，方便马上看清楚界面
            if let Some(sample) = find_sample() {
                app.import_file(sample);
                if let Some(s) = app.store.active_scheme_mut() {
                    s.name = "示例动画".to_owned();
                }
            }
        }
        app
    }

    fn can_play_video(&self) -> bool {
        self.info.is_some() && !self.is_image
    }

    fn load_active(&mut self) {
        self.decoder = None;
        self.texture = None;
        self.tex_size = (0, 0);
        self.info = None;
        self.is_image = false;
        self.playing = false;

        let Some(scheme) = self.store.active_scheme().cloned() else {
            return;
        };
        let path = PathBuf::from(&scheme.path);
        if !path.is_file() {
            self.status = format!("找不到上次的文件：{}", scheme.path);
            return;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        let image_exts = ["png", "jpg", "jpeg", "bmp", "webp"];
        if image_exts.contains(&ext.as_str()) {
            if let Some((w, h, rgba)) = media::load_image(&path) {
                self.set_texture(w, h, rgba);
                self.is_image = true;
                self.status = "图片已载入".to_owned();
            } else {
                self.status = "图片读取失败".to_owned();
            }
            return;
        }
        match media::probe(&path) {
            Some(mut info) => {
                if info.fps <= 0.0 {
                    info.fps = 25.0;
                }
                self.info = Some(info);
                self.time = scheme.start as f64;
                // 静默启动或窗口隐藏时不需要预览解码器，上屏会自己解码
                if !self.silent && !self.window_hidden {
                    let dec = Decoder::start(path, info);
                    dec.seek(scheme.start as f64);
                    self.decoder = Some(dec);
                }
                self.status = format!(
                    "{}×{} · {:.1} 秒 · {:.0} 帧/秒",
                    info.width, info.height, info.duration, info.fps
                );
            }
            None => {
                self.status = "这个文件读不出视频信息，可能格式不支持".to_owned();
            }
        }
    }

    fn set_texture(&mut self, w: usize, h: usize, rgba: Vec<u8>) {
        let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
        self.tex_size = (w, h);
        match &mut self.texture {
            Some(t) if t.resolution() == [w, h] => {
                t.set(img, egui::TextureOptions::LINEAR);
            }
            _ => {
                // 只保留一张贴图，旧帧直接丢掉，内存占用保持在最低
                self.texture =
                    Some(self.ctx.load_texture("frame", img, egui::TextureOptions::LINEAR));
            }
        }
    }

    fn import_file(&mut self, path: PathBuf) {
        let full = path.to_string_lossy().to_string();
        // 同一个文件再导入一次，就直接切回原来的方案，不重复添加
        if let Some(i) = self.store.schemes.iter().position(|s| s.path == full) {
            if i != self.store.active {
                self.store.active = i;
                self.mark_dirty();
                self.load_active();
            }
            return;
        }
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("未命名")
            .to_owned();
        let scheme = Scheme::new(name, full);
        self.store.schemes.push(scheme);
        self.store.active = self.store.schemes.len() - 1;
        self.mark_dirty();
        self.load_active();
    }

    fn pick_and_import(&mut self) {
        if let Some(p) = rfd::FileDialog::new()
            .set_title("选择视频或图片")
            .add_filter("视频", &["mp4", "mov", "avi", "mkv", "webm", "m4v", "gif"])
            .add_filter("图片", &["png", "jpg", "jpeg", "bmp", "webp"])
            .pick_file()
        {
            self.import_file(p);
        }
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.save_timer = 0.6;
    }

    /// 圆形选区在视频里的位置（像素）
    fn circle_px(&self) -> Option<(f32, f32, f32, f32, f32)> {
        let s = self.store.active_scheme()?;
        let (tw, th) = self.tex_size;
        if tw == 0 || th == 0 {
            return None;
        }
        let (vw, vh) = (tw as f32, th as f32);
        let min_dim = vw.min(vh);
        let cxp = s.cx * vw;
        let cyp = s.cy * vh;
        let r = s.r * min_dim;
        Some((cxp, cyp, r, vw, vh))
    }

    fn clamp_scheme(&mut self) {
        let Some((_cxp, _cyp, _r, vw, vh)) = self.circle_px() else {
            return;
        };
        let min_dim = vw.min(vh);
        if let Some(s) = self.store.active_scheme_mut() {
            let (cx, cy, r) = clamp_circle(s.cx, s.cy, s.r, vw, vh, min_dim);
            s.cx = cx;
            s.cy = cy;
            s.r = r;
        }
    }

    /// 屏幕预览：返回（贴图取样范围，在屏幕里的位置比例）
    fn preview_map(&self) -> Option<(Rect, Rect)> {
        let (cxp, cyp, r, vw, vh) = self.circle_px()?;
        let side = 2.0 * r;
        let (sw, sh) = (self.store.screen_w as f32, self.store.screen_h as f32);
        if side <= 1.0 || sw <= 1.0 || sh <= 1.0 {
            return None;
        }
        let (vis_w, vis_h) = if self.store.fill_cover {
            // 铺满：正方形选区放大到能盖住屏幕，多出来的裁掉
            let k = (sw / side).max(sh / side);
            (sw / k, sh / k)
        } else {
            // 完整：整个圆形选区都看得见，空的地方补黑
            (side, side)
        };
        let u0 = ((cxp - vis_w / 2.0) / vw).clamp(0.0, 1.0);
        let v0 = ((cyp - vis_h / 2.0) / vh).clamp(0.0, 1.0);
        let u1 = ((cxp + vis_w / 2.0) / vw).clamp(0.0, 1.0);
        let v1 = ((cyp + vis_h / 2.0) / vh).clamp(0.0, 1.0);
        let uv = Rect::from_min_max(
            Pos2::new(u0, v0),
            Pos2::new(u1.max(u0 + 0.001), v1.max(v0 + 0.001)),
        );
        let dest = if self.store.fill_cover {
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))
        } else {
            let s = sw.min(sh);
            Rect::from_center_size(
                Pos2::new(0.5, 0.5),
                Vec2::new(s / sw, s / sh),
            )
        };
        Some((uv, dest))
    }

    fn pump(&mut self, ctx: &egui::Context) {
        if let Some(dec) = &self.decoder {
            if let Some(frame) = dec.poll() {
                self.time = frame.time;
                let (w, h) = (frame.width, frame.height);
                let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &frame.rgba);
                match &mut self.texture {
                    Some(t) if t.resolution() == [w, h] => {
                        t.set(img, egui::TextureOptions::LINEAR);
                    }
                    _ => {
                        self.texture =
                            Some(ctx.load_texture("frame", img, egui::TextureOptions::LINEAR));
                        self.tex_size = (w, h);
                    }
                }
            }
        }

        if let Some(rx) = &self.export_rx {
            if let Ok(res) = rx.try_recv() {
                self.exporting = false;
                self.export_rx = None;
                match res {
                    Ok(p) => self.status = format!("已导出：{}", p.display()),
                    Err(e) => self.status = e,
                }
            }
        }

        if self.dirty {
            self.save_timer -= ctx.input(|i| i.stable_dt);
            if self.save_timer <= 0.0 {
                self.dirty = false;
                self.store.save();
            }
        }

        if self.playing && self.decoder.is_some() {
            ctx.request_repaint();
        }

        // 后台连接结果
        if let Some(rx) = &self.connecting {
            match rx.try_recv() {
                Ok(Ok((pump, info))) => {
                    let (w, h) = if info.width > 0 && info.height > 0 {
                        (info.width, info.height)
                    } else {
                        (self.store.screen_w, self.store.screen_h)
                    };
                    self.store.screen_w = w;
                    self.store.screen_h = h;
                    self.mark_dirty();
                    self.status = format!(
                        "正在往风扇屏推送（{} · {}×{} · 固件 {}）",
                        info.path, w, h, info.version
                    );
                    self.device_info = Some(info);
                    self.pump = Some(pump);
                    self.connecting = None;
                }
                Ok(Err(e)) => {
                    self.status = e;
                    self.connecting = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.status = "连接风扇屏失败".to_owned();
                    self.connecting = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        // 推流线程汇报进度
        if self.pump.is_some() {
            if let Ok(s) = self.status_shared.lock() {
                if !s.is_empty() {
                    self.status = s.clone();
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }

        // 视频加载好后自动上屏（启动或切换方案）
        if self.pending_lcd && self.info.is_some() && self.pump.is_none() && self.connecting.is_none() {
            self.pending_lcd = false;
            self.start_lcd();
        }
        // 静默模式：设备可能晚一点插上，没连上就每 3 秒重试一次
        if self.silent && self.info.is_some() && self.pump.is_none() && self.connecting.is_none() {
            let due = self
                .auto_retry
                .map(|t| t.elapsed() >= std::time::Duration::from_secs(3))
                .unwrap_or(true);
            if due {
                self.auto_retry = Some(std::time::Instant::now());
                self.start_lcd();
            }
        } else {
            self.auto_retry = None;
        }
    }

    /// 开始上屏：只往风扇屏的 LCD 推，界面线程不做任何等待
    fn start_lcd(&mut self) {
        if self.pump.is_some() || self.connecting.is_some() {
            return;
        }
        if self.info.is_none() {
            self.status = if self.is_image || self.store.active_scheme().is_some() {
                "只有视频能上屏".to_owned()
            } else {
                "先导入一个视频再上屏".to_owned()
            };
            return;
        }
        let Some(path) = device::find_port() else {
            self.status =
                "没找到风扇屏：请插好屏（USB 33C3 / 7788 或 7792）".to_owned();
            return;
        };
        let Some(scheme) = self.store.active_scheme().cloned() else {
            self.status = "先导入一个视频".to_owned();
            return;
        };
        let Some(info) = self.info else {
            self.status = "只有视频能上屏".to_owned();
            return;
        };
        let crop = media::crop_box(info, scheme.cx, scheme.cy, scheme.r);
        let rotation = self.store.rotation;
        let fallback = (self.store.screen_w, self.store.screen_h);
        let status_shared = self.status_shared.clone();
        if let Ok(mut s) = status_shared.lock() {
            s.clear();
        }

        let (tx, rx) = std::sync::mpsc::channel();
        self.connecting = Some(rx);
        self.status = "正在连接风扇屏…".to_owned();
        // 连接 + 出图都在后台做，界面不会卡
        std::thread::spawn(move || {
            let res = device::Session::open(&path).and_then(|session| {
                let info = session.info.clone();
                let (w, h) = if info.width > 0 && info.height > 0 {
                    (info.width * LCD_SCALE, info.height * LCD_SCALE)
                } else {
                    (fallback.0 * LCD_SCALE, fallback.1 * LCD_SCALE)
                };
                device::start_pump(
                    session,
                    PathBuf::from(&scheme.path),
                    crop,
                    (w, h),
                    scheme.start,
                    20,
                    rotation,
                    status_shared,
                )
                .map(|p| (p, info))
            });
            let _ = tx.send(res);
        });
    }

    fn stop_lcd(&mut self) {
        if let Some(mut p) = self.pump.take() {
            p.stop();
        }
        self.connecting = None;
        self.status = "已停止上屏".to_owned();
    }

    fn lcd_running(&self) -> bool {
        self.pump.is_some()
    }

    fn export_current(&mut self) {
        let Some(scheme) = self.store.active_scheme().cloned() else {
            self.status = "先导入一个视频".to_owned();
            return;
        };
        let Some(info) = self.info else {
            self.status = "只有视频能导出成屏幕视频".to_owned();
            return;
        };
        let default_name = format!(
            "{}_{}x{}.mp4",
            scheme.name, self.store.screen_w, self.store.screen_h
        );
        let mut dialog = rfd::FileDialog::new()
            .set_title("导出屏幕视频")
            .add_filter("MP4 视频", &["mp4"])
            .set_file_name(&default_name);
        if let Some(videos) = dirs_videos() {
            dialog = dialog.set_directory(videos);
        }
        let Some(dst) = dialog.save_file() else {
            return;
        };

        let (tx, rx) = std::sync::mpsc::channel();
        self.export_rx = Some(rx);
        self.exporting = true;
        self.status = "正在导出…".to_owned();

        let src = PathBuf::from(&scheme.path);
        let args = (
            scheme.cx,
            scheme.cy,
            scheme.r,
            scheme.start,
            self.max_duration,
            self.store.screen_w,
            self.store.screen_h,
            self.store.fill_cover,
            self.store.rotation,
        );
        std::thread::spawn(move || {
            let res = media::export_video(
                &src, &dst, info, args.0, args.1, args.2, args.3, args.4, args.5, args.6,
                args.7, args.8,
            )
            .map(|_| dst.clone());
            let _ = tx.send(res);
        });
    }
}

// 名字太长就截断加省略号
fn fit_text(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_owned();
    }
    let head: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", head)
}

// 自带的示例动画：程序目录下的 samples/demo.mp4，开发时也在工程目录里找
fn find_sample() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("samples").join("demo.mp4"));
            candidates.push(dir.join("demo.mp4"));
            candidates.push(dir.join("..").join("..").join("samples").join("demo.mp4"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("samples").join("demo.mp4"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn dirs_videos() -> Option<PathBuf> {
    let profile = std::env::var("USERPROFILE").ok()?;
    let p = PathBuf::from(profile).join("Videos");
    if p.is_dir() {
        Some(p)
    } else {
        None
    }
}

// 环形网格：从内圆到外圈，用来压暗圆外或把屏幕外圈涂黑
fn ring(center: Pos2, radius: f32, outer: f32, color: Color32) -> egui::Shape {
    let seg = 120;
    let mut mesh = egui::Mesh::default();
    for i in 0..=seg {
        let a = i as f32 / seg as f32 * std::f32::consts::TAU;
        let (s, c) = a.sin_cos();
        mesh.vertices.push(egui::epaint::Vertex {
            pos: center + Vec2::new(c * radius, s * radius),
            uv: egui::epaint::WHITE_UV,
            color,
        });
        mesh.vertices.push(egui::epaint::Vertex {
            pos: center + Vec2::new(c * outer, s * outer),
            uv: egui::epaint::WHITE_UV,
            color,
        });
    }
    for i in 0..seg {
        let a = (i * 2) as u32;
        mesh.indices
            .extend_from_slice(&[a, a + 1, a + 2, a + 1, a + 3, a + 2]);
    }
    egui::Shape::mesh(mesh)
}

/// 圆形选区的边界规则：整块正方形选区必须留在画面里，缩放和移动用同一套限制
fn clamp_circle(cx: f32, cy: f32, r: f32, vw: f32, vh: f32, min_dim: f32) -> (f32, f32, f32) {
    // 1) 半径最多到画面短边的一半（再大选区就出画面了）
    let mut r = r.clamp(0.02, 0.5);
    // 2) 圆心收回画面里
    let half_x = (r * min_dim / vw).min(0.5);
    let half_y = (r * min_dim / vh).min(0.5);
    let cx = cx.clamp(half_x, 1.0 - half_x);
    let cy = cy.clamp(half_y, 1.0 - half_y);
    // 3) 缩放也受同样的边界限制：不能超过当前位置到最近一条边的距离
    let edge = (cx * vw)
        .min((1.0 - cx) * vw)
        .min(cy * vh)
        .min((1.0 - cy) * vh);
    r = r.min((edge / min_dim).max(0.02));
    (cx, cy, r)
}

fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text).color(Color32::from_rgb(0x14, 0x14, 0x14)))
        .fill(PILL)
}

/// 按角度把贴图画到矩形里（0/90/180/270）
fn image_rotated(
    painter: &egui::Painter,
    tex: egui::TextureId,
    rect: Rect,
    uv: Rect,
    deg: u16,
) {
    if deg % 360 == 0 {
        painter.add(egui::Shape::image(tex, rect, uv, Color32::WHITE));
        return;
    }
    let (u0, v0, u1, v1) = (uv.min.x, uv.min.y, uv.max.x, uv.max.y);
    // 目标四角依次是左上、右上、右下、左下
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()];
    let uvs = match deg % 360 {
        90 => [(u0, v1), (u0, v0), (u1, v0), (u1, v1)],
        180 => [(u1, v1), (u0, v1), (u0, v0), (u1, v0)],
        _ => [(u1, v0), (u1, v1), (u0, v1), (u0, v0)],
    };
    let mut mesh = egui::Mesh::default();
    mesh.texture_id = tex;
    for i in 0..4 {
        mesh.vertices.push(egui::epaint::Vertex {
            pos: corners[i],
            uv: Pos2::new(uvs[i].0, uvs[i].1),
            color: Color32::WHITE,
        });
    }
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(egui::Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::clamp_circle;

    #[test]
    fn 圆形选区不会跑出画面() {
        // 16:9 画面，半径超过短边一半会被压回去
        let (cx, cy, r) = clamp_circle(0.5, 0.5, 0.9, 1920.0, 1080.0, 1080.0);
        assert!(r <= 0.5);
        assert!((cx - 0.5).abs() < 1e-6 && (cy - 0.5).abs() < 1e-6);
        // 靠边时：选区仍然完整留在画面里
        let (cx, cy, r) = clamp_circle(0.99, 0.01, 0.4, 1920.0, 1080.0, 1080.0);
        let half_h = r * 1080.0 / 1080.0;
        assert!(cy - half_h >= -1e-6 && cy + half_h <= 1.0 + 1e-6);
        assert!(cx - r * 1080.0 / 1920.0 >= -1e-6);
        // 放大时不会超过中心到最近边的距离
        let (cx, cy, r) = clamp_circle(0.25, 0.5, 0.5, 1920.0, 1080.0, 1080.0);
        assert!(r * 1080.0 <= cx * 1920.0 + 1e-3);
        assert!((1.0 - (cy + r)).abs() < 1e-6 || cy + r <= 1.0);
    }
}

impl eframe::App for App {
    /// 窗口被收进托盘后，egui 不再画界面，但这里还会周期性被调用，
    /// 用它来收托盘菜单的点击，保证「显示窗口」随时能叫回来。
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 最小化到任务栏：关闭界面释放 GUI 内存，推流交给后台模式
        if !self.allow_close && ctx.input(|i| i.viewport().minimized).unwrap_or(false) {
            self.switch_to_background(ctx);
            return;
        }
        // 窗口隐藏时停掉预览解码器，释放解码器与帧缓冲
        if self.window_hidden && self.decoder.is_some() {
            self.decoder = None;
            self.texture = None;
            self.playing = false;
        }
        self.handle_tray(ctx);
        // 窗口隐藏后 ui() 不再运行，后台任务（连接结果、自动上屏、重试）由这里驱动
        if self.window_hidden {
            self.pump(ctx);
        }
        if self.tray_visible_poll_needed() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // 窗口创建后补一次标题（eframe 初始标题可能为空，影响单实例唤醒）
        if !self.title_set {
            self.title_set = true;
            instance::set_window_title();
        }
        // 静默启动：立刻隐藏，只留托盘
        if self.silent && !self.silent_hidden {
            self.silent_hidden = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            instance::hide_window();
        }
        // 最小化到任务栏：关闭界面释放 GUI 内存，推流交给后台模式
        if !self.allow_close && ctx.input(|i| i.viewport().minimized).unwrap_or(false) {
            self.switch_to_background(&ctx);
            return;
        }
        // 点 ×：关闭界面释放内存，推流交给后台模式继续跑
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            self.switch_to_background(&ctx);
            return;
        }
        self.handle_tray(&ctx);
        self.pump(&ctx);
        self.tick_screenshot(&ctx);
        self.nav_panel(ui);
        self.bottom_strip(ui);
        self.main_panel(ui);
        self.handle_dropped_files(&ctx);
        // 空格键播放/暂停
        if self.can_play_video() && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            self.playing = !self.playing;
            if let Some(d) = &self.decoder {
                d.set_playing(self.playing);
            }
        }
    }
}

impl App {
    /// 收进托盘/最小化：关闭界面释放 GUI 内存，推流转交后台模式继续
    fn switch_to_background(&mut self, ctx: &egui::Context) {
        // 把正在进行的推流线程转交给后台（不停止，画面不中断）
        if let Some(p) = self.pump.take() {
            if let Ok(mut g) = STASHED_PUMP.lock() {
                *g = Some(p);
            }
        }
        SWITCH_TO_BACKGROUND.store(true, Ordering::SeqCst);
        self.allow_close = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// 右下角托盘图标：点一下把窗口叫回来，菜单「退出」才真的结束
    fn handle_tray(&mut self, ctx: &egui::Context) {
        #[cfg(target_os = "windows")]
        {
            if let Some(t) = &self.tray {
                tray::poll(t);
            }
            let show = self
                .tray
                .as_ref()
                .map(|t| t.show.swap(false, Ordering::SeqCst))
                .unwrap_or(false);
            let quit = self
                .tray
                .as_ref()
                .map(|t| t.quit.swap(false, Ordering::SeqCst))
                .unwrap_or(false);
            if show {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                instance::show_window();
                let was_hidden = self.window_hidden;
                self.window_hidden = false;
                // 隐藏时停掉了预览解码器，重新显示时恢复
                if was_hidden && self.decoder.is_none() && self.store.active_scheme().is_some() {
                    self.load_active();
                }
            }
            if quit {
                self.stop_lcd();
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        #[cfg(not(target_os = "windows"))]
        let _ = ctx;
    }

    fn tray_visible_poll_needed(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.tray.is_some()
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if let Some(p) = dropped.into_iter().next() {
            self.import_file(p);
        }
    }

    fn nav_panel(&mut self, root: &mut egui::Ui) {
        egui::Panel::left("nav")
            .exact_size(216.0)
            .resizable(false)
            .frame(
                egui::Frame::NONE
                    .fill(BG_NAV)
                    .inner_margin(egui::Margin::symmetric(14, 12)),
            )
            .show(root, |ui| {
                // 顶部卡片：只留一个圆形标记，不写字
                egui::Frame::NONE
                    .fill(Color32::from_rgb(0x1E, 0x1E, 0x1E))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        let width = ui.available_width();
                        let (r, _) = ui.allocate_exact_size(
                            Vec2::new(width, 34.0),
                            Sense::hover(),
                        );
                        let c = r.center();
                        ui.painter()
                            .circle_filled(c, 17.0, Color32::from_rgb(0x2A, 0x2A, 0x2A));
                        ui.painter().circle_stroke(
                            c,
                            11.0,
                            Stroke::new(1.6, Color32::from_rgb(0x66, 0x66, 0x66)),
                        );
                        ui.painter()
                            .circle_filled(c, 3.0, Color32::from_rgb(0xDD, 0xDD, 0xDD));
                    });

                ui.add_space(14.0);
                nav_row(ui, "主页", false);
                nav_row(ui, "屏幕显示", true);

                // 底部：开机自动启动开关
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    let mut on = self.autostart;
                    if ui
                        .checkbox(
                            &mut on,
                            egui::RichText::new("开机自动启动")
                                .size(12.5)
                                .color(TEXT_MAIN),
                        )
                        .changed()
                    {
                        self.autostart = on;
                        autostart::set_enabled(on);
                        self.status = if on {
                            "已设置开机自动启动".to_owned()
                        } else {
                            "已取消开机自动启动".to_owned()
                        };
                    }
                    ui.add_space(2.0);
                    ui.label(
                        egui::RichText::new("关闭窗口后仍会继续上屏")
                            .size(10.5)
                            .color(TEXT_DIM),
                    );
                });
            });
    }

    fn bottom_strip(&mut self, root: &mut egui::Ui) {
        egui::Panel::bottom("strip")
            .exact_size(190.0)
            .frame(
                egui::Frame::NONE
                    .fill(BG_MAIN)
                    .inner_margin(egui::Margin::symmetric(18, 10)),
            )
            .show(root, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("方案").size(15.0).strong());
                    if ui.button("＋ 新建方案").clicked() {
                        self.pick_and_import();
                    }
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(format!(
                            "共 {} 个 · 点×只缩到任务栏，程序继续推送",
                            self.store.schemes.len()
                        ))
                        .size(11.0)
                        .color(TEXT_DIM),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(&self.status)
                                .size(11.0)
                                .color(TEXT_DIM),
                        );
                    });
                });
                ui.add_space(4.0);

                let mut switch_to: Option<usize> = None;
                let mut remove: Option<usize> = None;
                let active = self.store.active;
                egui::ScrollArea::horizontal()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for i in 0..self.store.schemes.len() {
                                let is_active = i == active;
                                let name = fit_text(&self.store.schemes[i].name, 12);
                                let sub = std::path::Path::new(&self.store.schemes[i].path)
                                    .file_name()
                                    .and_then(|x| x.to_str())
                                    .map(|x| fit_text(x, 14))
                                    .unwrap_or_default();

                                let (rect, resp) = ui.allocate_exact_size(
                                    Vec2::new(132.0, 116.0),
                                    Sense::click(),
                                );
                                let card = rect.shrink(1.0);
                                ui.painter().rect_filled(
                                    card,
                                    CornerRadius::same(8),
                                    if is_active {
                                        Color32::from_rgb(0x2C, 0x2C, 0x2C)
                                    } else if resp.hovered() {
                                        BG_CARD
                                    } else {
                                        Color32::from_rgb(0x1F, 0x1F, 0x1F)
                                    },
                                );
                                ui.painter().rect_stroke(
                                    card,
                                    CornerRadius::same(8),
                                    Stroke::new(
                                        1.0,
                                        if is_active { PILL } else { LINE },
                                    ),
                                    egui::StrokeKind::Inside,
                                );
                                // 缩略图：当前方案显示真画面，其他显示占位圆
                                let thumb = Rect::from_min_size(
                                    card.min + Vec2::new(8.0, 8.0),
                                    Vec2::new(116.0, 66.0),
                                );
                                ui.painter().rect_filled(
                                    thumb,
                                    CornerRadius::same(6),
                                    Color32::BLACK,
                                );
                                let mut drawn = false;
                                if is_active {
                                    if let (Some((uv, _dest)), Some(tex)) =
                                        (self.preview_map(), &self.texture)
                                    {
                                        // 缩略图按比例铺满，不拉伸
                                        let uv_aspect = (uv.width() / uv.height())
                                            .max(0.0001);
                                        let box_aspect =
                                            thumb.width() / thumb.height().max(0.0001);
                                        let draw_uv;
                                        if uv_aspect > box_aspect {
                                            let w = uv.height() * box_aspect;
                                            let cx = uv.center().x;
                                            draw_uv = Rect::from_min_max(
                                                Pos2::new(cx - w / 2.0, uv.min.y),
                                                Pos2::new(cx + w / 2.0, uv.max.y),
                                            );
                                        } else {
                                            let h = uv.width() / box_aspect;
                                            let cy = uv.center().y;
                                            draw_uv = Rect::from_min_max(
                                                Pos2::new(uv.min.x, cy - h / 2.0),
                                                Pos2::new(uv.max.x, cy + h / 2.0),
                                            );
                                        }
                                        ui.painter().add(egui::Shape::image(
                                            tex.id(),
                                            thumb,
                                            draw_uv,
                                            Color32::WHITE,
                                        ));
                                        drawn = true;
                                    }
                                }
                                if !drawn {
                                    let c = thumb.center();
                                    ui.painter().circle_stroke(
                                        c,
                                        18.0,
                                        Stroke::new(1.4, Color32::from_rgb(0x55, 0x55, 0x55)),
                                    );
                                    ui.painter().circle_filled(
                                        c,
                                        3.0,
                                        Color32::from_rgb(0x55, 0x55, 0x55),
                                    );
                                }
                                ui.painter().text(
                                    Pos2::new(card.min.x + 8.0, card.min.y + 84.0),
                                    egui::Align2::LEFT_CENTER,
                                    &name,
                                    egui::FontId::proportional(12.0),
                                    if is_active { TEXT_MAIN } else { TEXT_DIM },
                                );
                                ui.painter().text(
                                    Pos2::new(card.min.x + 8.0, card.min.y + 98.0),
                                    egui::Align2::LEFT_CENTER,
                                    &sub,
                                    egui::FontId::proportional(9.5),
                                    Color32::from_rgb(0x70, 0x70, 0x70),
                                );
                                let del = Rect::from_center_size(
                                    Pos2::new(card.max.x - 12.0, card.min.y + 12.0),
                                    Vec2::new(18.0, 18.0),
                                );
                                let del_resp = ui.interact(
                                    del,
                                    ui.scope_id().with(("del", i)),
                                    Sense::click(),
                                );
                                if del_resp.hovered() {
                                    ui.painter().circle_filled(
                                        del.center(),
                                        8.0,
                                        Color32::from_rgb(0x44, 0x44, 0x44),
                                    );
                                }
                                ui.painter().text(
                                    del.center(),
                                    egui::Align2::CENTER_CENTER,
                                    "×",
                                    egui::FontId::proportional(11.0),
                                    TEXT_DIM,
                                );
                                if del_resp.clicked() {
                                    remove = Some(i);
                                } else if resp.clicked() {
                                    switch_to = Some(i);
                                }
                            }
                        });
                    });

                if let Some(i) = switch_to {
                    if i != self.store.active {
                        self.store.active = i;
                        self.mark_dirty();
                        // 上屏中切换方案：先停掉旧推流，加载新方案后自动重新上屏
                        if self.pump.is_some() {
                            self.stop_lcd();
                        }
                        self.load_active();
                    }
                    self.pending_lcd = true;
                }
                if let Some(i) = remove {
                    self.store.schemes.remove(i);
                    if self.store.active >= self.store.schemes.len() {
                        self.store.active = self.store.schemes.len().saturating_sub(1);
                    }
                    self.mark_dirty();
                    self.load_active();
                    self.pending_lcd = true;
                }
            });
    }

    fn main_panel(&mut self, root: &mut egui::Ui) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(BG_MAIN)
                    .inner_margin(egui::Margin::symmetric(18, 12)),
            )
            .show(root, |ui| {
                // 标题行
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("屏幕显示").size(23.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // 选中方案即自动上屏，这里只需要一个停止按钮
                        if self.lcd_running() {
                            if ui
                                .add(primary_button("停止上屏"))
                                .on_hover_text("关掉风扇屏上的画面")
                                .clicked()
                            {
                                self.stop_lcd();
                            }
                        } else if self.connecting.is_some() {
                            ui.label(
                                egui::RichText::new("连接中…")
                                    .size(12.0)
                                    .color(TEXT_DIM),
                            );
                        }
                        ui.add_space(6.0);
                        if ui
                            .add_enabled(
                                self.info.is_some() && !self.exporting,
                                egui::Button::new(if self.exporting {
                                    "正在导出…"
                                } else {
                                    "导出视频"
                                }),
                            )
                            .clicked()
                        {
                            self.export_current();
                        }
                        ui.add_space(6.0);
                        if ui.button("＋ 导入视频").clicked() {
                            self.pick_and_import();
                        }
                    });
                });
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(8.0);

                ui.horizontal_top(|ui| {
                    // 左：视频选区（占满除预览以外的空间）
                    let preview_w = 300.0;
                    let canvas_w = (ui.available_width() - preview_w - 14.0).max(200.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(canvas_w, ui.available_height()),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.label(egui::RichText::new("视频选区").size(13.0).strong());
                            self.canvas_controls(ui);
                            let rect = ui.available_rect_before_wrap();
                            self.canvas(ui, rect);
                        },
                    );
                    ui.add_space(10.0);
                    // 右：屏幕预览
                    ui.allocate_ui_with_layout(
                        Vec2::new(preview_w, ui.available_height()),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            self.preview_column(ui);
                        },
                    );
                });
            });
    }

    
    fn canvas_controls(&mut self, ui: &mut egui::Ui) {
        let dur = self.info.map(|i| i.duration).unwrap_or(0.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    self.can_play_video(),
                    egui::Button::new(if self.playing { "暂停" } else { "播放" })
                        .min_size(Vec2::new(66.0, 24.0)),
                )
                .clicked()
            {
                self.playing = !self.playing;
                if let Some(d) = &self.decoder {
                    d.set_playing(self.playing);
                }
            }
            if dur > 0.0 {
                let mut t = self.time;
                let slider = ui.add(
                    egui::Slider::new(&mut t, 0.0..=dur)
                        .show_value(false)
                        .trailing_fill(true),
                );
                if slider.changed() {
                    self.time = t;
                    if let Some(d) = &self.decoder {
                        d.seek(t);
                    }
                    if let Some(s) = self.store.active_scheme_mut() {
                        s.start = t as f32;
                    }
                    self.mark_dirty();
                }
                ui.label(
                    egui::RichText::new(format!("{:.1}/{:.1}s", self.time, dur))
                        .size(10.5)
                        .color(TEXT_DIM),
                );
            }
        });
        if dur > 0.0 {
            ui.label(
                egui::RichText::new("拖圆圈移动 · 拖圆边小方块缩放 · 滚轮微调 · 滑块位置是导出起点")
                    .size(10.5)
                    .color(TEXT_DIM),
            );
        } else if self.is_image {
            ui.label(
                egui::RichText::new("这是一张图片：拖圆圈选择要显示的部分")
                    .size(10.5)
                    .color(TEXT_DIM),
            );
        }
        ui.add_space(2.0);
    }

    fn preview_column(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("屏幕预览").size(13.0).strong());
        let square = self.store.screen_w == self.store.screen_h;
        ui.label(
            egui::RichText::new(if square {
                format!("{}×{} · 圆形屏幕", self.store.screen_w, self.store.screen_h)
            } else {
                format!("{}×{}", self.store.screen_w, self.store.screen_h)
            })
            .size(11.0)
            .color(TEXT_DIM),
        );
        ui.add_space(6.0);

        let avail = ui.available_size();
        let max_h = (avail.y - 110.0).max(150.0);
        let sw = self.store.screen_w.max(1) as f32;
        let sh = self.store.screen_h.max(1) as f32;
        let scale = (max_h / sh).min((avail.x - 16.0) / sw);
        let size = Vec2::new(sw * scale, sh * scale);
        let (outer, _) = ui.allocate_exact_size(size + Vec2::splat(12.0), Sense::hover());
        let screen = Rect::from_center_size(outer.center(), size);
        let painter = ui.painter();
        painter.rect_filled(outer, CornerRadius::same(14), BG_CANVAS);
        painter.rect_filled(screen, CornerRadius::same(8), Color32::BLACK);

        if let Some((uv, dest)) = self.preview_map() {
            if let Some(tex) = &self.texture {
                let dst = Rect::from_min_max(
                    screen.min
                        + Vec2::new(dest.min.x * screen.width(), dest.min.y * screen.height()),
                    screen.min
                        + Vec2::new(dest.max.x * screen.width(), dest.max.y * screen.height()),
                );
                image_rotated(painter, tex.id(), dst, uv, self.store.rotation);
            }
        } else {
            painter.text(
                screen.center(),
                egui::Align2::CENTER_CENTER,
                "等待视频",
                egui::FontId::proportional(12.0),
                Color32::from_rgb(0x60, 0x60, 0x60),
            );
        }

        if square {
            // 圆形屏幕：圆外的角落涂黑
            let clipped = painter.with_clip_rect(screen);
            let big = screen.width().max(screen.height()) * 2.0;
            clipped.add(ring(screen.center(), size.x / 2.0, big, Color32::BLACK));
            painter.circle_stroke(
                screen.center(),
                size.x / 2.0,
                Stroke::new(1.0, Color32::from_rgb(0x50, 0x50, 0x50)),
            );
        } else {
            painter.rect_stroke(
                screen,
                CornerRadius::same(8),
                Stroke::new(1.0, Color32::from_rgb(0x50, 0x50, 0x50)),
                egui::StrokeKind::Inside,
            );
        }

        ui.add_space(8.0);
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new(format!(
                    "{}X{}",
                    self.store.screen_w, self.store.screen_h
                ))
                .size(13.0),
            );
        });
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("旋转").size(11.0).color(TEXT_DIM));
            for deg in [0u16, 90, 180, 270] {
                if ui
                    .selectable_label(self.store.rotation == deg, format!("{}°", deg))
                    .clicked()
                {
                    if self.store.rotation != deg {
                        self.store.rotation = deg;
                        self.mark_dirty();
                        // 上屏中改角度：重新起一遍推流
                        if self.pump.is_some() {
                            self.stop_lcd();
                            self.start_lcd();
                        }
                    }
                }
            }
        });
        ui.add_space(4.0);
        if self.connecting.is_some() {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("正在连接风扇屏…")
                    .size(10.5)
                    .color(TEXT_DIM),
            );
        } else if let Some(d) = &self.device_info {
            if self.pump.is_some() {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(format!(
                        "正在推送到风扇屏 · {} · {}×{} · 固件 {}",
                        d.path, d.width, d.height, d.version
                    ))
                    .size(10.5)
                    .color(TEXT_DIM),
                );
            }
        }
    }

    fn canvas(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let (_area, resp) = ui.allocate_exact_size(rect.size(), Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(8), BG_CANVAS);

        let Some(tex) = self.texture.clone() else {
            let c = rect.center();
            let r = (rect.height().min(rect.width()) * 0.17).clamp(38.0, 84.0);
            let mut points = Vec::new();
            for i in 0..80 {
                let a = i as f32 / 80.0 * std::f32::consts::TAU;
                let (s, cc) = a.sin_cos();
                points.push(c + Vec2::new(cc * r, s * r));
            }
            let painter = ui.painter_at(rect);
            painter.extend(egui::Shape::dashed_line(
                &points,
                Stroke::new(1.6, Color32::from_rgb(0x50, 0x50, 0x50)),
                7.0,
                6.0,
            ));
            painter.text(
                c + Vec2::new(0.0, r + 26.0),
                egui::Align2::CENTER_CENTER,
                "① 导入视频　② 拖圆圈选位置　③ 方案自动保存",
                egui::FontId::proportional(13.0),
                TEXT_DIM,
            );
            painter.text(
                c + Vec2::new(0.0, r + 47.0),
                egui::Align2::CENTER_CENTER,
                "也可以直接把视频文件拖进窗口",
                egui::FontId::proportional(11.0),
                Color32::from_rgb(0x66, 0x66, 0x66),
            );
            return;
        };

        let (tw, th) = self.tex_size;
        if tw == 0 || th == 0 {
            return;
        }
        let video_aspect = tw as f32 / th as f32;
        let mut fit = rect.shrink(14.0);
        if fit.width() / fit.height() > video_aspect {
            let w = fit.height() * video_aspect;
            fit = Rect::from_center_size(fit.center(), Vec2::new(w, fit.height()));
        } else {
            let h = fit.width() / video_aspect;
            fit = Rect::from_center_size(fit.center(), Vec2::new(fit.width(), h));
        }

        ui.painter_at(rect).add(egui::Shape::image(
            tex.id(),
            fit,
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
            Color32::from_rgb(0xF0, 0xF0, 0xF0),
        ));

        let Some(scheme) = self.store.active_scheme().cloned() else {
            return;
        };
        let min_dim = fit.width().min(fit.height());
        let center = Pos2::new(
            fit.min.x + scheme.cx * fit.width(),
            fit.min.y + scheme.cy * fit.height(),
        );
        let radius = (scheme.r * min_dim).max(8.0);

        // 圆外压暗
        ui.painter_at(rect).add(ring(
            center,
            radius,
            rect.width().max(rect.height()) * 2.0,
            Color32::from_black_alpha(150),
        ));
        let painter = ui.painter_at(rect);
        painter.circle_stroke(center, radius, Stroke::new(1.8, Color32::WHITE));
        painter.circle_stroke(center, radius + 2.2, Stroke::new(1.0, ACCENT));
        let len = radius * 0.16;
        let cross = Stroke::new(1.0, Color32::from_white_alpha(150));
        painter.line_segment(
            [center - Vec2::new(len, 0.0), center + Vec2::new(len, 0.0)],
            cross,
        );
        painter.line_segment(
            [center - Vec2::new(0.0, len), center + Vec2::new(0.0, len)],
            cross,
        );
        let handle = Rect::from_center_size(center + Vec2::new(radius, 0.0), Vec2::splat(12.0));
        painter.rect_filled(handle, CornerRadius::same(3), Color32::WHITE);
        painter.rect_stroke(
            handle,
            CornerRadius::same(3),
            Stroke::new(1.0, ACCENT),
            egui::StrokeKind::Outside,
        );

        let mut changed = false;
        if resp.drag_started() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if handle.expand(8.0).contains(pos) || (pos - center).length() > radius * 0.92 {
                    self.drag = DragMode::Resize;
                } else if (pos - center).length() <= radius {
                    self.drag = DragMode::Move;
                } else {
                    self.drag = DragMode::None;
                }
            }
        }
        if resp.dragged() {
            let delta = ui.input(|i| i.pointer.delta());
            match self.drag {
                DragMode::Move => {
                    if let Some(s) = self.store.active_scheme_mut() {
                        s.cx += delta.x / fit.width();
                        s.cy += delta.y / fit.height();
                    }
                    changed = true;
                }
                DragMode::Resize => {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        let d = (pos - center).length() / min_dim;
                        if let Some(s) = self.store.active_scheme_mut() {
                            s.r = d;
                        }
                        changed = true;
                    }
                }
                DragMode::None => {}
            }
        }
        if resp.drag_stopped() {
            self.drag = DragMode::None;
        }
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.0 {
                if let Some(s) = self.store.active_scheme_mut() {
                    s.r += scroll * 0.0006;
                }
                changed = true;
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if changed {
            self.clamp_scheme();
            self.mark_dirty();
        }

        painter.text(
            fit.min + Vec2::new(6.0, -2.0),
            egui::Align2::LEFT_BOTTOM,
            format!(
                "选区直径 {:.0} px（视频 {}×{}）",
                radius * 2.0 / fit.width() * tw as f32,
                tw,
                th
            ),
            egui::FontId::proportional(10.5),
            TEXT_DIM,
        );
    }

    fn tick_screenshot(&mut self, ctx: &egui::Context) {
        if self.screenshot.is_none() {
            return;
        }
        self.frames += 1;
        ctx.request_repaint();
        if self.frames >= 90 && !self.shot_requested {
            self.shot_requested = true;
            let path = self.screenshot.clone();
            let flag = self.shot_done.clone();
            ctx.request_screenshot(move |img| {
                if let Some(path) = path {
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let [w, h] = img.resolution();
                    let mut bytes = Vec::with_capacity(w * h * 4);
                    for p in img.pixels() {
                        bytes.extend_from_slice(&p.to_array());
                    }
                    if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
                        let _ = buf.save(&path);
                    }
                }
                flag.store(true, Ordering::SeqCst);
            });
        }
        if self.shot_done.load(Ordering::SeqCst) {
            self.allow_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

fn nav_row(ui: &mut egui::Ui, label: &str, active: bool) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), 40.0),
        Sense::hover(),
    );
    if active {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(9), PILL);
    }
    let icon = Pos2::new(rect.min.x + 18.0, rect.center().y);
    let color = if active {
        Color32::from_rgb(0x14, 0x14, 0x14)
    } else {
        Color32::from_rgb(0x9A, 0x9A, 0x9A)
    };
    ui.painter()
        .circle_stroke(icon, 6.0, Stroke::new(1.5, color));
    ui.painter().circle_filled(icon, 2.0, color);
    ui.painter().text(
        Pos2::new(rect.min.x + 34.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.5),
        color,
    );
}

