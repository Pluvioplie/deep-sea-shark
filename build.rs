// 给 Windows 可执行文件嵌入图标与版本信息，并配置 FFmpeg 静态库链接
fn main() {
    // FFmpeg 静态库目录：通过环境变量 FFMPEG_LIB_DIR 或 FFMPEG_DIR/lib 指定
    let lib_dir = match std::env::var("FFMPEG_LIB_DIR") {
        Ok(v) => v,
        Err(_) => match std::env::var("FFMPEG_DIR") {
            Ok(dir) => format!("{dir}/lib"),
            Err(_) => panic!(
                "请设置环境变量 FFMPEG_DIR 或 FFMPEG_LIB_DIR 指向 FFmpeg 静态库目录（见 README 的「编译」章节）"
            ),
        },
    };
    println!("cargo:rustc-link-search=native={lib_dir}");
    // 用链接器组解决 FFmpeg 各静态库之间的循环依赖
    println!("cargo:rustc-link-arg=-Wl,--start-group");
    for lib in [
        "avfilter", "swscale", "swresample", "avdevice", "avformat", "avcodec", "avutil",
        "bcrypt", "user32", "ole32", "atomic",
    ] {
        println!("cargo:rustc-link-arg=-l{lib}");
    }
    println!("cargo:rustc-link-arg=-Wl,--end-group");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/app.ico");
        res.set("FileDescription", "丛林豹上屏工具");
        res.set("ProductName", "Deep Sea Shark");
        res.set("FileVersion", "1.0.0");
        res.set("ProductVersion", "1.0.0");
        let version: u64 = 0x0001_0000_0000_0000; // 1.0.0.0
        res.set_version_info(winres::VersionInfo::FILEVERSION, version);
        res.set_version_info(winres::VersionInfo::PRODUCTVERSION, version);
        res.compile().unwrap();
    }
}