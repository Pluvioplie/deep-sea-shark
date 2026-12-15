// 方案的保存与读取：上次用过的视频和圆形选区都留在软件里，随时切换
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 一个方案 = 一个视频 + 一个圆形选区
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scheme {
    pub name: String,
    pub path: String,
    /// 圆心（0~1，按视频宽高）
    pub cx: f32,
    pub cy: f32,
    /// 半径（占视频短边的比例）
    pub r: f32,
    /// 从视频第几秒开始取
    pub start: f32,
}

impl Scheme {
    pub fn new(name: String, path: String) -> Self {
        Self {
            name,
            path,
            cx: 0.5,
            cy: 0.5,
            r: 0.3,
            start: 0.0,
        }
    }
}

/// 整个存档
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Store {
    pub version: u32,
    pub screen_w: u32,
    pub screen_h: u32,
    /// true = 铺满（裁掉四角）；false = 完整显示（留黑边）
    #[serde(default = "default_cover")]
    pub fill_cover: bool,
    /// 画面旋转角度：0 / 90 / 180 / 270
    #[serde(default)]
    pub rotation: u16,
    pub active: usize,
    pub schemes: Vec<Scheme>,
}

fn default_cover() -> bool {
    true
}

impl Default for Store {
    fn default() -> Self {
        Self {
            version: 1,
            // 原程序界面截图里的风扇屏是 360×360 的圆形屏（星际积木V4 LCD）
            screen_w: 360,
            screen_h: 360,
            fill_cover: true,
            rotation: 0,
            active: 0,
            schemes: Vec::new(),
        }
    }
}

pub fn store_path() -> PathBuf {
    let base = std::env::var("APPDATA")
        .ok()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("JungleLeopardDisplayLean").join("schemes.json")
}

impl Store {
    /// 返回存档；第二个值表示是不是第一次打开（没有存档）
    pub fn load_with_flag() -> (Self, bool) {
        let p = store_path();
        match std::fs::read_to_string(&p) {
            Ok(text) => (serde_json::from_str::<Store>(&text).unwrap_or_default(), false),
            Err(_) => (Store::default(), true),
        }
    }

    
    pub fn save(&self) {
        let p = store_path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(&p, text);
        }
    }

    pub fn active_scheme(&self) -> Option<&Scheme> {
        self.schemes.get(self.active)
    }

    pub fn active_scheme_mut(&mut self) -> Option<&mut Scheme> {
        self.schemes.get_mut(self.active)
    }
}