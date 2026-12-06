//! Weather illustrations powered by Bas Milius Meteocons (MIT-licensed static
//! filled vector SVGs) rasterized on demand at exact device-pixel resolution via
//! `resvg` into Direct2D/Composition surfaces.

use std::sync::OnceLock;

use super::*;
use resvg::{tiny_skia, usvg};

impl Gfx {
    pub fn weather_icon(&self, glyph: WeatherGlyph, scale: f32) -> Result<CompositionSurfaceBrush> {
        let side = (40.0 * scale).round().max(1.0) as u32;
        self.draw(side, side, |dc| paint(dc, glyph, scale))
    }
}

fn svg_source(glyph: WeatherGlyph) -> &'static str {
    match glyph {
        WeatherGlyph::Sun => include_str!("../../assets/weather/clear-day.svg"),
        WeatherGlyph::Moon => include_str!("../../assets/weather/clear-night.svg"),
        WeatherGlyph::PartlyCloudy => include_str!("../../assets/weather/partly-cloudy-day.svg"),
        WeatherGlyph::NightCloud => include_str!("../../assets/weather/partly-cloudy-night.svg"),
        WeatherGlyph::Cloud => include_str!("../../assets/weather/overcast.svg"),
        WeatherGlyph::Fog => include_str!("../../assets/weather/fog.svg"),
        WeatherGlyph::Rain => include_str!("../../assets/weather/rain.svg"),
        WeatherGlyph::Snow => include_str!("../../assets/weather/snow.svg"),
        WeatherGlyph::Storm => include_str!("../../assets/weather/thunderstorms-rain.svg"),
        WeatherGlyph::Unknown => include_str!("../../assets/weather/not-available.svg"),
    }
}

fn parsed_tree(glyph: WeatherGlyph) -> Result<&'static usvg::Tree> {
    static SUN: OnceLock<std::result::Result<usvg::Tree, String>> = OnceLock::new();
    static MOON: OnceLock<std::result::Result<usvg::Tree, String>> = OnceLock::new();
    static PARTLY_CLOUDY: OnceLock<std::result::Result<usvg::Tree, String>> = OnceLock::new();
    static NIGHT_CLOUD: OnceLock<std::result::Result<usvg::Tree, String>> = OnceLock::new();
    static CLOUD: OnceLock<std::result::Result<usvg::Tree, String>> = OnceLock::new();
    static FOG: OnceLock<std::result::Result<usvg::Tree, String>> = OnceLock::new();
    static RAIN: OnceLock<std::result::Result<usvg::Tree, String>> = OnceLock::new();
    static SNOW: OnceLock<std::result::Result<usvg::Tree, String>> = OnceLock::new();
    static STORM: OnceLock<std::result::Result<usvg::Tree, String>> = OnceLock::new();
    static UNKNOWN: OnceLock<std::result::Result<usvg::Tree, String>> = OnceLock::new();

    let slot = match glyph {
        WeatherGlyph::Sun => &SUN,
        WeatherGlyph::Moon => &MOON,
        WeatherGlyph::PartlyCloudy => &PARTLY_CLOUDY,
        WeatherGlyph::NightCloud => &NIGHT_CLOUD,
        WeatherGlyph::Cloud => &CLOUD,
        WeatherGlyph::Fog => &FOG,
        WeatherGlyph::Rain => &RAIN,
        WeatherGlyph::Snow => &SNOW,
        WeatherGlyph::Storm => &STORM,
        WeatherGlyph::Unknown => &UNKNOWN,
    };
    let parsed = slot.get_or_init(|| {
        usvg::Tree::from_str(svg_source(glyph), &usvg::Options::default())
            .map_err(|err| err.to_string())
    });
    parsed
        .as_ref()
        .map_err(|msg| anyhow::anyhow!("weather svg parse error ({glyph:?}): {msg}"))
}

fn rasterize_glyph(glyph: WeatherGlyph, side: u32) -> Result<IconImage> {
    let side = side.max(1);
    let tree = parsed_tree(glyph)?;
    let mut pixmap = tiny_skia::Pixmap::new(side, side)
        .ok_or_else(|| anyhow::anyhow!("failed to allocate weather pixmap {side}x{side}"))?;
    let src = tree.size();
    let sx = side as f32 / src.width().max(1.0);
    let sy = side as f32 / src.height().max(1.0);
    resvg::render(
        tree,
        tiny_skia::Transform::from_scale(sx, sy),
        &mut pixmap.as_mut(),
    );
    let mut bgra = pixmap.take();
    // `tiny_skia::Pixmap` stores premultiplied RGBA; Direct2D expects premultiplied BGRA.
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Ok(IconImage {
        width: side,
        height: side,
        bgra,
    })
}

fn paint(dc: &ID2D1DeviceContext, glyph: WeatherGlyph, scale: f32) -> Result<()> {
    let side = (40.0 * scale).round().max(1.0) as u32;
    let image = rasterize_glyph(glyph, side)?;
    draw_image(
        dc,
        &image,
        side as f32,
        side as f32,
        D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_meteocon_glyph_rasterizes_with_visible_pixels() -> Result<()> {
        let glyphs = [
            WeatherGlyph::Sun,
            WeatherGlyph::PartlyCloudy,
            WeatherGlyph::Cloud,
            WeatherGlyph::Rain,
            WeatherGlyph::Storm,
            WeatherGlyph::Snow,
            WeatherGlyph::Fog,
            WeatherGlyph::Moon,
            WeatherGlyph::NightCloud,
            WeatherGlyph::Unknown,
        ];
        for glyph in glyphs {
            for side in [24u32, 64] {
                let image = rasterize_glyph(glyph, side)?;
                assert_eq!(image.width, side);
                assert_eq!(image.height, side);
                assert_eq!(image.bgra.len(), (side * side * 4) as usize);
                let visible_pixels = image
                    .bgra
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|p| p[3] > 20)
                    .count();
                assert!(
                    visible_pixels > 10,
                    "Meteocons icon {glyph:?} at {side}px rendered empty"
                );
            }
        }
        Ok(())
    }
}
