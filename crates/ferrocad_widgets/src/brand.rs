//! The FerroCAD application mark.
//!
//! One embedded PNG serves both in-app chrome and the native window icon. gpui's
//! [`gpui::svg`] element renders an alpha mask painted in one ink, so a full-colour
//! brand image must travel through [`gpui::img`] with a [`gpui::RenderImage`] instead.
//! The PNG is decoded once and cached.
//!
//! The source is `branding/png/ferrocad-app-icon-256.png` from the repository logo
//! pack; keep the copy beside this module in sync when the pack changes.

use std::sync::{Arc, OnceLock};

use gpui::{IntoElement, RenderImage, img, prelude::*, px};
use image::{Frame, ImageBuffer, ImageFormat, Rgba};

/// The embedded app icon (256×256 RGBA).
pub const APP_ICON_PNG: &[u8] = include_bytes!("../assets/ferrocad-app-icon.png");

fn render_image() -> Arc<RenderImage> {
    static IMAGE: OnceLock<Arc<RenderImage>> = OnceLock::new();
    IMAGE
        .get_or_init(|| {
            let decoded = image::load_from_memory_with_format(APP_ICON_PNG, ImageFormat::Png)
                .expect("the embedded FerroCAD app icon is a valid PNG")
                .to_rgba8();
            let (width, height) = decoded.dimensions();
            let mut bytes = decoded.into_raw();
            // gpui's RenderImage holds BGRA; the pack's PNG is RGBA.
            for pixel in bytes.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            let buffer: ImageBuffer<Rgba<u8>, Vec<u8>> =
                ImageBuffer::from_raw(width, height, bytes).expect("RGBA buffer size matches");
            Arc::new(RenderImage::new([Frame::new(buffer)]))
        })
        .clone()
}

/// The app icon as a square image element, for the title bar and About card.
pub fn mark(size: f32) -> impl IntoElement {
    img(render_image()).flex_none().w(px(size)).h(px(size))
}

/// The app icon as raw RGBA pixels for a native platform window (`WindowOptions.icon`,
/// currently X11). Decoded separately from the BGRA render image so the caller gets
/// the byte order `image::RgbaImage` promises.
pub fn window_icon() -> Option<Arc<image::RgbaImage>> {
    static ICON: OnceLock<Option<Arc<image::RgbaImage>>> = OnceLock::new();
    ICON.get_or_init(|| {
        image::load_from_memory_with_format(APP_ICON_PNG, ImageFormat::Png)
            .ok()
            .map(|decoded| Arc::new(decoded.to_rgba8()))
    })
    .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_mark_decodes_to_a_square_rgba_icon() {
        assert!(APP_ICON_PNG.starts_with(b"\x89PNG\r\n\x1a\n"));
        let icon = window_icon().expect("the icon PNG decodes");
        assert_eq!((icon.width(), icon.height()), (256, 256));
        let render = render_image();
        assert_eq!(render.size(0).width.0, 256);
        assert_eq!(render.size(0).height.0, 256);
    }
}
