//! Album art: downloaded once per track, downscaled, rendered as colored
//! half-blocks (two vertical pixels per terminal cell).

use std::io::Read;

use ratatui::style::Color;

#[derive(Clone, Debug)]
pub struct AlbumArt {
    #[allow(dead_code)]
    pub width: u16,
    #[allow(dead_code)]
    pub height: u16,
    /// One entry per cell: (top pixel, bottom pixel).
    pub cells: Vec<Vec<(Color, Color)>>,
}

pub fn fetch(url: &str, width: u16, height: u16) -> Option<AlbumArt> {
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(8))
        .user_agent("ytm-player/1.0")
        .build();
    let response = agent.get(url).call().ok()?;
    let mut bytes = Vec::new();
    response.into_reader().read_to_end(&mut bytes).ok()?;
    let image = image::load_from_memory(&bytes).ok()?;
    let width = width.max(1) as u32;
    let height = height.max(1) as u32;
    let resized = image
        .resize_exact(width, height * 2, image::imageops::FilterType::Triangle)
        .to_rgb8();
    let mut cells = Vec::with_capacity(height as usize);
    for row in 0..height {
        let mut line = Vec::with_capacity(width as usize);
        for col in 0..width {
            let top = resized.get_pixel(col, row * 2);
            let bottom = resized.get_pixel(col, row * 2 + 1);
            line.push((
                Color::Rgb(top[0], top[1], top[2]),
                Color::Rgb(bottom[0], bottom[1], bottom[2]),
            ));
        }
        cells.push(line);
    }
    Some(AlbumArt {
        width: width as u16,
        height: height as u16,
        cells,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn art_struct_is_addressable() {
        let art = AlbumArt {
            width: 1,
            height: 1,
            cells: vec![vec![(Color::Red, Color::Blue)]],
        };
        assert_eq!(art.cells[0][0].0, Color::Red);
    }
}
