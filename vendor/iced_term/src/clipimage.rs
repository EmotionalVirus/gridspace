//! gridspace patch: turn a clipboard image (e.g. a screenshot) into a PNG file
//! so its path can be pasted into an agent. Claude Code attaches an image when
//! it is given the path of an image file.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Pasted images older than this are deleted the next time one is saved.
const KEEP_FOR: Duration = Duration::from_secs(7 * 24 * 3600);

/// Saves the clipboard's image to `%TEMP%\gridspace-paste\clipboard-<ms>.png`.
/// Returns `None` when the clipboard holds no image or anything fails.
pub fn save_clipboard_image() -> Option<PathBuf> {
    let image = arboard::Clipboard::new().ok()?.get_image().ok()?;
    if image.width == 0 || image.height == 0 {
        return None;
    }
    let dir = std::env::temp_dir().join("gridspace-paste");
    std::fs::create_dir_all(&dir).ok()?;
    prune(&dir);

    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis();
    let path = dir.join(format!("clipboard-{stamp}.png"));
    let file = std::io::BufWriter::new(std::fs::File::create(&path).ok()?);
    let mut encoder = png::Encoder::new(file, image.width as u32, image.height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .ok()?
        .write_image_data(&image.bytes)
        .ok()?;
    Some(path)
}

fn prune(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > KEEP_FOR);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
