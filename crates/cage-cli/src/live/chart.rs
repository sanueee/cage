//! Column charts over the last minutes. One terminal column is one time slot.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

use super::text;

/// Room for the scale to the left of the columns.
const SCALE: u16 = 8;
const EIGHTHS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

#[derive(Debug, Clone, Copy)]
pub struct TimeAxis {
    pub columns: usize,
    /// Seconds per column.
    pub step: i64,
}

impl TimeAxis {
    /// Three minutes on a narrow screen, up to ten on a very wide one.
    pub fn for_width(width: u16) -> Self {
        let columns = usize::from(width.saturating_sub(SCALE));
        Self { columns, step: if columns < 75 { 4 } else { 2 } }
    }

    /// Minute marks. `end` names the last column.
    pub fn draw(self, buf: &mut Buffer, area: Rect, end: &str) {
        let dim = Style::new().add_modifier(Modifier::DIM);
        let per_minute = 60 / self.step as usize;
        let mut put = |last_column: usize, label: &str| {
            // Every label ends in the column it names.
            if let Some(x) = (last_column + 1).checked_sub(text::width(label)) {
                buf.set_string(area.x + SCALE + x as u16, area.y, label, dim);
            }
        };
        let now = self.columns - 1;
        put(now, end);
        for minute in 1..=now / per_minute {
            put(now - minute * per_minute, &format!("-{minute} мин"));
        }
    }
}

/// The top of the scale is the largest value on screen, written next to it.
pub fn columns(buf: &mut Buffer, area: Rect, values: &[u64], unit: fn(u64) -> String, style: Style) {
    let dim = Style::new().add_modifier(Modifier::DIM);
    let peak = values.iter().copied().max().unwrap_or(0);
    if area.height == 0 {
        return;
    }
    if peak == 0 {
        buf.set_string(area.x + SCALE, area.bottom() - 1, "за это время ничего", dim);
        return;
    }
    buf.set_string(area.x, area.y, text::right(&unit(peak), usize::from(SCALE) - 1), dim);
    if area.height > 1 {
        buf.set_string(area.x, area.bottom() - 1, text::right("0", usize::from(SCALE) - 1), dim);
    }
    let full = u128::from(area.height) * 8;
    for (x, value) in (area.x + SCALE..area.right()).zip(values) {
        // Rounded up: a small value next to a huge one must not disappear.
        let mut level = (u128::from(*value) * full).div_ceil(u128::from(peak)) as usize;
        for y in (area.y..area.bottom()).rev() {
            buf.set_string(x, y, EIGHTHS[level.min(8)], style);
            level = level.saturating_sub(8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(values: &[u64], height: u16) -> Vec<String> {
        let area = Rect::new(0, 0, SCALE + values.len() as u16, height);
        let mut buf = Buffer::empty(area);
        columns(&mut buf, area, values, |n| n.to_string(), Style::new());
        (0..height).map(|y| (0..area.width).map(|x| buf[(x, y)].symbol()).collect()).collect()
    }

    #[test]
    fn the_peak_fills_the_height_and_nothing_vanishes() {
        assert_eq!(draw(&[0, 1, 500, 1000], 2), ["   1000    █", "      0  ▁██"]);
        assert_eq!(draw(&[u64::MAX, 0], 1)[0].chars().nth(8), Some('█'));
    }

    #[test]
    fn minutes_are_counted_from_the_last_column() {
        let axis = TimeAxis::for_width(SCALE + 40);
        let area = Rect::new(0, 0, SCALE + 40, 1);
        let mut buf = Buffer::empty(area);
        axis.draw(&mut buf, area, "сейчас");
        let text: String = (SCALE..area.width).map(|x| buf[(x, 0)].symbol()).collect();
        assert_eq!(text, format!("{:>10}{:>15}{:>15}", "-2 мин", "-1 мин", "сейчас"));
    }
}
