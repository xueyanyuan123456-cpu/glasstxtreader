//! `--shot <out dir> <txt folder>`: render the UI offscreen at several
//! window sizes and time a folder search. Used by CI to check layout.

use super::gfx::{widez, Gfx};
use super::input::{wnd_proc, with, APP};
use super::*;
use crate::glass::spring::Rect;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Dispatch messages until `done`; returns the longest single dispatch.
fn pump(done: impl Fn(&App) -> bool) -> f64 {
    let start = Instant::now();
    let mut worst = 0f64;
    let mut msg = MSG::default();
    while start.elapsed().as_secs() < 120 {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let t = Instant::now();
                DispatchMessageW(&msg);
                worst = worst.max(t.elapsed().as_secs_f64() * 1000.0);
            }
        }
        if with(|a| done(a)) == Some(true) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    worst
}

fn idle(a: &App) -> bool {
    a.folder_loading.is_none() && !a.doc_loading && a.job.is_none()
}

fn save(app: &mut App, path: &Path) {
    app.invalidate();
    app.render();
    let (w, h) = (app.width as u32, app.height as u32);
    let Ok(out) = app.gfx.gpu.layer(w, h) else { return };
    let mut floats: Vec<(crate::glass::renderer::Layer, Rect)> = Vec::new();
    if app.search_open {
        let p = app.search_panel();
        floats.extend(app.panel_layer(&p).map(|l| (l, p.rect)));
        floats.extend(app.panel_header_layer(false, &p).map(|l| (l, Rect::new(p.rect.x, p.rect.y, p.rect.w, p.body.y))));
    }
    if app.settings_open {
        let p = app.settings_panel();
        floats.extend(app.panel_layer(&p).map(|l| (l, p.rect)));
        // Header strip composited above body, as on screen.
        floats.extend(app.panel_header_layer(true, &p).map(|l| (l, Rect::new(p.rect.x, p.rect.y, p.rect.w, p.body.y))));
    }
    if app.fav_panel.as_ref().is_none_or(|p| !p.from_button) {
        if let Some((l, r)) = app.fav_layer() {
            floats.push((l, r));
        }
    }
    if let Some((l, r)) = app.fav_entry_layer() {
        floats.push((l, r));
    }
    if let Some(l) = app.fav_panel_layer() {
        floats.push((l, app.fav_panel.as_ref().map(|p| p.region).unwrap_or_default()));
    }
    if let (Some(l), Some(r)) = (app.hover_layer.clone(), app.hover_cur) {
        floats.push((l, r));
    }
    app.sync_sel();
    if let (Some(l), Some(r)) = (app.sel_layer.clone(), app.sel_cur) {
        floats.push((l, r));
    }
    if let Some(l) = app.menu_layer() {
        floats.push((l, app.menu.as_ref().map(|m| m.region).unwrap_or_default()));
    }
    let Some(layers) = &app.layers else { return };
    app.gfx.paint(&out, || {
        app.gfx.image(&layers.scene, 0.0, 0.0);
        for (l, r) in &floats {
            app.gfx.image(l, r.x.floor(), r.y.floor());
        }
    });
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        out.tex.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut staging = None;
        if app.gfx.gpu.device.CreateTexture2D(&desc, None, Some(&mut staging)).is_err() {
            return;
        }
        let Some(staging) = staging else { return };
        app.gfx.gpu.context.CopyResource(&staging, &out.tex);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        if app.gfx.gpu.context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map)).is_err() {
            return;
        }
        // 32-bit top-down BMP.
        let size = w * h * 4;
        let mut bmp = Vec::with_capacity(54 + size as usize);
        bmp.extend_from_slice(b"BM");
        for v in [54 + size, 0, 54, 40, w, (-(h as i32)) as u32] {
            bmp.extend_from_slice(&v.to_le_bytes());
        }
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&32u16.to_le_bytes());
        bmp.extend_from_slice(&[0; 24]);
        for y in 0..h as usize {
            let row = std::slice::from_raw_parts((map.pData as *const u8).add(y * map.RowPitch as usize), w as usize * 4);
            bmp.extend_from_slice(row);
        }
        app.gfx.gpu.context.Unmap(&staging, 0);
        let _ = std::fs::write(path, bmp);
    }
}

pub unsafe fn run(paths: PortablePaths, mut settings: Settings, args: &[PathBuf]) -> i32 {
    let [out, folder] = args else { return 2 };
    let _ = std::fs::create_dir_all(out);
    let class = widez("glasstxtreader_shot");
    let wc = WNDCLASSW { lpfnWndProc: Some(wnd_proc), lpszClassName: PCWSTR(class.as_ptr()), ..Default::default() };
    RegisterClassW(&wc);
    let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), PCWSTR(class.as_ptr()), PCWSTR::null(), WS_POPUP, 0, 0, 16, 16, None, None, None, None) else {
        return 3;
    };
    let gfx = match Gfx::new(None, 1.0) {
        Ok(g) => g,
        Err(e) => {
            let _ = std::fs::write(out.join("log.txt"), format!("graphics init failed: {e}"));
            return 4;
        }
    };
    settings.search_texts = vec!["灯火".into()];
    settings.anim.enabled = false;
    let app = App::new(hwnd, paths, settings, gfx, 1280.0, 820.0);
    APP.with(|a| *a.borrow_mut() = Some(app));
    let mut log = String::new();

    let t = Instant::now();
    with(|a| a.load_folder(folder.clone(), None));
    let worst = pump(idle);
    with(|a| {
        log += &format!("folder: {} txt in {} ms, longest UI stall {worst:.1} ms\n", a.files.len(), t.elapsed().as_millis());
    });
    let t = Instant::now();
    with(|a| {
        a.open_search();
    });
    let worst = pump(idle);
    with(|a| {
        log += &format!("search: {} hits in {} ms, longest UI stall {worst:.1} ms\n", a.hits.total, t.elapsed().as_millis());
        a.collapse_search();
    });
    pump(idle);

    let cases: [(&str, f32, f32, &str, u8); 8] = [
        ("small", 640.0, 440.0, "white", 0),
        ("small-search", 640.0, 440.0, "teal", 1),
        ("small-settings", 640.0, 440.0, "paper", 2),
        ("normal-search", 1280.0, 820.0, "sakura", 1),
        ("normal-settings", 1280.0, 820.0, "lavender", 2),
        ("night-menu", 1280.0, 820.0, "night", 3),
        ("full", 2560.0, 1400.0, "sea", 0),
        ("full-night-search", 1920.0, 1040.0, "forest", 1),
    ];
    for (name, w, h, theme, overlay) in cases {
        with(|a| {
            a.menu = None;
            a.settings_open = false;
            a.search_open = false;
            (a.width, a.height) = (w, h);
            a.settings.page_theme = theme.into();
            a.layers = None;
            a.invalidate();
            a.render();
            match overlay {
                1 => a.open_search(),
                2 => a.open_settings(),
                3 => {
                    a.open_menu(MenuKind::Theme, Id::ThemeMenu);
                }
                _ => {}
            }
        });
        pump(idle);
        with(|a| save(a, &out.join(format!("{name}.bmp"))));
    }
    // Morph frames: at t = 0 the button must sit exactly where it was.
    for (name, ms) in [("morph-before", None), ("morph-0ms", Some(0)), ("morph-60ms", Some(60))] {
        with(|a| {
            a.menu = None;
            a.settings_open = false;
            a.search_open = false;
            (a.width, a.height) = (1280.0, 820.0);
            a.settings.page_theme = "teal".into();
            a.settings.anim.enabled = true;
            a.layers = None;
            a.invalidate();
            a.render();
            if let Some(ms) = ms {
                a.open_menu(MenuKind::Theme, Id::ThemeMenu);
                if let Some(m) = &mut a.menu {
                    m.motion.advance(ms as f32 / 1000.0);
                }
            }
            save(a, &out.join(format!("{name}.bmp")));
        });
    }
    // Settings scrolled down: theme cards must stay below the
    // title strip, never paint into it (build 16 acceptance).
    with(|a| {
        a.menu = None;
        a.search_open = false;
        (a.width, a.height) = (1280.0, 820.0);
        a.settings.page_theme = "white".into();
        a.layers = None;
        a.invalidate();
        a.render();
        a.open_settings();
        a.settings_scroll = 420.0;
        a.dirty_settings = true;
        a.render();
        save(a, &out.join("settings-scrolled.bmp"));
        a.settings_scroll = 0.0;
        a.close_settings();
    });
    // Favorite glass three states (build 19): resting button,
    // right-click page expanded, closed back to button.
    with(|a| {
        a.menu = None;
        a.settings_open = false;
        a.search_open = false;
        (a.width, a.height) = (1280.0, 820.0);
        a.settings.page_theme = "teal".into();
        a.settings.anim.enabled = true;
        a.fav_visible = true;
        a.layers = None;
        a.invalidate();
        a.render();
        save(a, &out.join("fav-resting.bmp"));
        a.open_favorites_button();
        if let Some(p) = &mut a.fav_panel { p.motion.finish(); }
        a.paint_fav_icon();
        a.paint_fav_content();
        a.present_fav_panel();
        // Build 20 acceptance: with the button page open, the left
        // file-row hover, selected marker and sidebar entry all
        // stay alive (state split, no fav_open conflation).
        if let Some(i) = a.entries.iter().position(|e| !e.is_dir && e.path != a.current_path) {
            a.hover = Id::FileRow(i);
            a.hover_id = None;
            a.hover_to = None;
            a.hover_cur = None;
            a.sync_hover_glass();
            a.step_hover(1.0);
        }
        a.fav_entry = 1.0;
        save(a, &out.join("fav-expanded.bmp"));
        a.hover = Id::Nothing;
        a.sync_hover_glass();
        // Build 21 acceptance: clicking the button's own spot
        // with the page open closes it like blank space and
        // leaves the favorite state untouched.
        let fav_before = a.favorites.count();
        let btn = a.fav_rect();
        a.mouse_down(btn.x + btn.w / 2.0, btn.y + btn.h / 2.0);
        a.mouse_up();
        assert!(!a.button_fav(), "button-spot click must close the page");
        assert_eq!(a.favorites.count(), fav_before, "button-spot click must not toggle favorite");
        if let Some(p) = &mut a.fav_panel { p.motion.finish(); }
        a.step_fav(0.001);
        save(a, &out.join("fav-closed.bmp"));
    });
    // Imported wallpaper (one of the screenshots above reused as a picture).
    with(|a| {
        a.menu = None;
        a.import_background(&out.join("morph-before.bmp"));
        a.settings.page_theme = "white".into();
        a.invalidate();
        a.render();
        a.open_settings();
        save(a, &out.join("custom-background.bmp"));
    });
    let _ = std::fs::write(out.join("log.txt"), log);
    APP.with(|a| a.borrow_mut().take());
    0
}
