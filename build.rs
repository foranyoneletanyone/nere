use std::{env, fs, path::PathBuf};

use image::imageops::FilterType;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.png");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let img = image::open("assets/icon.png").expect("Failed to open assets/icon.png");

    // Generate compact 64x64 raw RGBA icon for tao window/taskbar without runtime PNG decoding.
    let window_icon = img.resize_exact(64, 64, FilterType::Lanczos3).to_rgba8();
    let rgba_path = out_dir.join("window_icon.rgba");
    fs::write(&rgba_path, window_icon.as_raw()).expect("Failed to write window_icon.rgba");

    // Generate Windows .ico and embed it as the executable file icon.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let exe_icon = img.resize_exact(256, 256, FilterType::Lanczos3);
        let ico_path = out_dir.join("icon.ico");
        exe_icon
            .save_with_format(&ico_path, image::ImageFormat::Ico)
            .expect("Failed to write icon.ico");

        #[cfg(windows)]
        {
            let mut res = winres::WindowsResource::new();
            res.set_icon(ico_path.to_str().expect("Invalid icon.ico path"));
            res.compile().expect("Failed to embed Windows icon resource");
        }
    }
}
