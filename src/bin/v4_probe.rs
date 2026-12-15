// 真机单帧测试：打开 V4 串口，初始化，推一张 JPEG，保持心跳若干秒后收尾。
// 用法：cargo run --release --bin v4_probe -- path\to\360x360.jpg [COM3] [秒数]

#[path = "../device.rs"]
mod device;

use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let jpeg_path = match args.get(1) {
        Some(v) => v,
        None => {
            eprintln!("用法：v4_probe <jpeg> [COMx] [保持秒数]");
            std::process::exit(2);
        }
    };
    let jpeg = match std::fs::read(jpeg_path) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("读 JPEG 失败：{}", e);
            std::process::exit(2);
        }
    };
    let port = args
        .get(2)
        .cloned()
        .or_else(device::find_port)
        .unwrap_or_else(|| {
            eprintln!("没有找到 VID 33C3 / PID 7788 或 7792 的串口");
            std::process::exit(2);
        });
    let hold: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(8);

    println!("端口：{}", port);
    println!("JPEG：{} 字节", jpeg.len());
    let mut session = match device::Session::open(&port) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("初始化失败：{}", e);
            std::process::exit(1);
        }
    };
    println!(
        "设备：{}×{} · 固件 {} · 型号 {} · region {}",
        session.info.width,
        session.info.height,
        session.info.version,
        session.info.model,
        session.info.region
    );
    if !session.show_still(&jpeg, Duration::from_secs(hold)) {
        eprintln!("发送失败");
        std::process::exit(1);
    }
    println!("已推送并保持 {} 秒，已发 EOI 收尾", hold);
}