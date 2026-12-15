// 右下角通知区（托盘）图标：点图标或菜单「显示窗口」把窗口叫回来，「退出」才真的退出
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct Tray {
    pub show: Arc<AtomicBool>,
    pub quit: Arc<AtomicBool>,
    _icon: tray_icon::TrayIcon,
}

/// 建一个 32×32 的黑色系圆点图标（深底 + 浅灰圈，浅色/深色任务栏都看得见）
fn make_icon() -> Option<tray_icon::Icon> {
    let (w, h) = (32u32, 32u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 - 15.5;
            let dy = y as f32 - 15.5;
            let d = (dx * dx + dy * dy).sqrt();
            let i = ((y * w + x) * 4) as usize;
            if d < 14.5 {
                let (r, g, b) = if d > 11.5 {
                    // 外圈：浅灰描边，保证在深色任务栏上也能看出来
                    (0xC8, 0xC8, 0xC8)
                } else if d > 8.5 {
                    // 中间：近黑
                    (0x1B, 0x1B, 0x1B)
                } else {
                    // 中心：中灰点
                    (0x9A, 0x9A, 0x9A)
                };
                rgba[i] = r;
                rgba[i + 1] = g;
                rgba[i + 2] = b;
                rgba[i + 3] = 255;
            }
        }
    }
    tray_icon::Icon::from_rgba(rgba, w, h).ok()
}

pub fn init() -> Option<Tray> {
    use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};

    let item_show = MenuItem::with_id(
        "show",
        "显示窗口",
        true,
        None::<muda::accelerator::Accelerator>,
    );
    let item_quit = MenuItem::with_id(
        "quit",
        "退出",
        true,
        None::<muda::accelerator::Accelerator>,
    );
    let menu = Menu::new();
    menu.append(&item_show).ok()?;
    menu.append(&PredefinedMenuItem::separator()).ok()?;
    menu.append(&item_quit).ok()?;

    let icon = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Deep Sea Shark")
        .with_icon(make_icon()?)
        .build()
        .ok()?;

    Some(Tray {
        show: Arc::new(AtomicBool::new(false)),
        quit: Arc::new(AtomicBool::new(false)),
        _icon: icon,
    })
}

use tray_icon::TrayIconBuilder;

/// 处理托盘菜单/图标的点击（每帧调用一次，非阻塞）
pub fn poll(tray: &Tray) {
    while let Ok(ev) = tray_icon::menu::MenuEvent::receiver().try_recv() {
        let id = ev.id().0.clone();
        if id == "show" {
            tray.show.store(true, Ordering::SeqCst);
        } else if id == "quit" {
            tray.quit.store(true, Ordering::SeqCst);
        }
    }
    // 只有「左键按下后松开」才把窗口叫回来；鼠标划过图标不算
    while let Ok(ev) = tray_icon::TrayIconEvent::receiver().try_recv() {
        if let tray_icon::TrayIconEvent::Click {
            button: tray_icon::MouseButton::Left,
            button_state: tray_icon::MouseButtonState::Up,
            ..
        } = ev
        {
            tray.show.store(true, Ordering::SeqCst);
        }
    }
}