use crate::{ColorTable, Palette};

/// The dB range that a palette's colours span.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub low: f32,
    pub high: f32,
}

impl Default for Range {
    fn default() -> Self {
        Self { low: -120.0, high: 0.0 }
    }
}

/// Every dB value of a spectrogram. Colours are applied afterwards, so a new palette or range
/// needs no new analysis.
pub struct Grid {
    bands: usize,
    columns: usize,
    levels: Vec<f32>,
}

impl Grid {
    /// Starts silent; columns are filled in as they arrive.
    pub fn new(bands: usize, columns: usize) -> Self {
        Self { bands, columns, levels: vec![f32::NEG_INFINITY; bands * columns] }
    }

    pub fn bands(&self) -> usize {
        self.bands
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    /// One column's levels, lowest frequency first.
    pub fn column(&self, column: usize) -> &[f32] {
        &self.levels[column * self.bands..][..self.bands]
    }

    pub fn set_column(&mut self, column: usize, levels: &[f32]) {
        self.levels[column * self.bands..][..self.bands].copy_from_slice(levels);
    }

    /// The loudest level that `row` of an image `rows` high should show, with row 0 at the top.
    ///
    /// Taking the loudest band keeps a pure tone visible when many bands share a row.
    pub fn level(&self, column: usize, row: usize, rows: usize) -> f32 {
        let from_bottom = rows - 1 - row;
        let low = from_bottom * self.bands / rows;
        let high = ((from_bottom + 1) * self.bands / rows).max(low + 1);
        self.column(column)[low..high].iter().copied().fold(f32::NEG_INFINITY, f32::max)
    }

    /// Colours one column of an RGBA image that is as wide as the grid.
    pub fn paint_column(&self, column: usize, colors: &ColorTable, image: &mut [[u8; 4]]) {
        let rows = image.len() / self.columns;
        for row in 0..rows {
            let [r, g, b] = colors.color(self.level(column, row, rows));
            image[row * self.columns + column] = [r, g, b, 255];
        }
    }

    /// RGB pixels with one row per band.
    pub fn to_rgb(&self, palette: Palette, range: Range) -> Vec<u8> {
        let colors = ColorTable::new(palette, range);
        (0..self.bands)
            .flat_map(|row| (0..self.columns).map(move |column| (column, row)))
            .flat_map(|(column, row)| colors.color(self.level(column, row, self.bands)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_puts_high_frequencies_on_top_and_clamps() {
        let mut grid = Grid::new(3, 2);
        grid.set_column(0, &[0.0, -60.0, -500.0]);
        let gray = |value| [value; 3];
        let expected = [gray(0), gray(0), gray(128), gray(0), gray(255), gray(0)].concat();
        assert_eq!(grid.to_rgb(Palette::Greyscale, Range::default()), expected);
    }

    #[test]
    fn painting_column_by_column_gives_the_same_picture() {
        let mut grid = Grid::new(3, 2);
        grid.set_column(0, &[0.0, -60.0, -90.0]);
        grid.set_column(1, &[-30.0, -100.0, -10.0]);
        let colors = ColorTable::new(Palette::Rainbow, Range::default());
        let mut image = [[0; 4]; 6];
        for column in 0..2 {
            grid.paint_column(column, &colors, &mut image);
        }
        let rgb: Vec<u8> = image.iter().flat_map(|&[r, g, b, _]| [r, g, b]).collect();
        assert_eq!(rgb, grid.to_rgb(Palette::Rainbow, Range::default()));
        assert!(image.iter().all(|pixel| pixel[3] == 255));
    }

    #[test]
    fn loudest_band_survives_shrinking() {
        let mut levels = vec![-90.0; 8193];
        levels[4000] = -10.0;
        let mut grid = Grid::new(8193, 1);
        grid.set_column(0, &levels);
        for rows in [1, 100, 1000, 8193] {
            let shown: Vec<_> = (0..rows).map(|row| grid.level(0, row, rows)).collect();
            assert_eq!(shown.iter().filter(|&&level| level == -10.0).count(), 1, "{rows}");
        }
        // Stretching repeats bands instead.
        assert_eq!((0..16386).filter(|&row| grid.level(0, row, 16386) == -10.0).count(), 2);
    }
}
