//! Page themes. Each theme is a static wallpaper (gradient + soft
//! colour blobs, something for the glass to refract) plus page colours.

pub type Rgb = u32;

pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    pub dark: bool,
    pub bg: [Rgb; 2],
    pub blobs: [Rgb; 4],
    pub card: Rgb,
    pub ink: Rgb,
    pub accent: Rgb,
}

macro_rules! theme {
    ($id:expr, $name:expr, $dark:expr, $bg:expr, $blobs:expr, $card:expr, $ink:expr, $accent:expr) => {
        Theme { id: $id, name: $name, dark: $dark, bg: $bg, blobs: $blobs, card: $card, ink: $ink, accent: $accent }
    };
}

pub const THEMES: [Theme; 8] = [
    theme!("white", "晨雾白", false, [0xF4F7FB, 0xDCE5F0], [0x8EC5FF, 0xC9B6FF, 0xFFD3A5, 0x9BE7D8], 0xFFFFFF, 0x1B1F24, 0x2F6FED),
    theme!("teal", "青瓷", false, [0xD9F2EA, 0xB5DDD3], [0x4FC3A1, 0x7FD8E8, 0xD8F3A8, 0x3FA7B5], 0xE4F5EC, 0x14302A, 0x0F8A6E),
    theme!("paper", "暖纸", false, [0xF7EEDC, 0xE9D9BA], [0xF4B860, 0xE8917A, 0xF7E08C, 0xC7B28A], 0xFBF3E2, 0x3A2F22, 0xB5651D),
    theme!("sakura", "樱粉", false, [0xFDEDF2, 0xF3D3E1], [0xFF9BB8, 0xC7A6FF, 0xFFC7A1, 0xFF7FA8], 0xFFF6F9, 0x3B2430, 0xD6456F),
    theme!("lavender", "薰衣草", false, [0xEFEBFB, 0xD6CFF2], [0x9F8CFF, 0x6FB8FF, 0xE8A6F0, 0x7D6BE0], 0xF8F6FF, 0x25213A, 0x6A55D8),
    theme!("sea", "海盐蓝", false, [0xE3F1FC, 0xBCDAF2], [0x3E9BF0, 0x57D6E0, 0xA7B8FF, 0x2F6FD0], 0xF3F9FF, 0x132A40, 0x1C78D0),
    theme!("night", "墨夜", true, [0x12151E, 0x05070B], [0x3B4CCA, 0x8A2F9E, 0x0F7C86, 0xB8495A], 0x151A23, 0xD6DCE5, 0x6EA8FF),
    theme!("forest", "松林夜", true, [0x0F1C18, 0x050B09], [0x1F8A5B, 0x2C6E8F, 0x9A8B2E, 0x145C4A], 0x12201B, 0xCFE0D6, 0x55C79A),
];

pub fn by_id(id: &str) -> &'static Theme {
    THEMES.iter().find(|t| t.id == id).unwrap_or(&THEMES[0])
}
