//! A row takes the whole width, even when the row above has more panes.

use egui::Rect;

pub fn layout(area: Rect, count: usize, tall: bool) -> Vec<Rect> {
    let columns = (count - 1).isqrt() + 1;
    let rows = count.div_ceil(columns);
    let area = if tall { transpose(area) } else { area };
    let mut panes = Vec::with_capacity(count);
    for row in 0..rows {
        let width = count / rows + usize::from(row < count % rows);
        let (top, bottom) = part(area.top(), area.bottom(), row, rows);
        for column in 0..width {
            let (left, right) = part(area.left(), area.right(), column, width);
            let pane = Rect::from_x_y_ranges(left..=right, top..=bottom);
            panes.push(if tall { transpose(pane) } else { pane });
        }
    }
    panes
}

fn transpose(rect: Rect) -> Rect {
    Rect::from_x_y_ranges(rect.y_range(), rect.x_range())
}

/// Leave one point for the line. Round shared edges only once.
fn part(start: f32, end: f32, index: usize, count: usize) -> (f32, f32) {
    let edge = |i| (start + (end - start + 1.0) * i as f32 / count as f32).round();
    let from = if index == 0 { start } else { edge(index) };
    let to = if index + 1 == count { end } else { edge(index + 1) - 1.0 };
    (from, to.max(from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::MAX_PANES;

    #[test]
    fn only_the_lines_between_panes_are_left_over() {
        for count in 1..=MAX_PANES {
            for tall in [false, true] {
                let area = Rect::from_x_y_ranges(17.0..=498.0, 33.0..=354.0);
                let panes = layout(area, count, tall);
                assert_eq!(panes.len(), count);
                let mut covered = 0.0;
                for (i, pane) in panes.iter().enumerate() {
                    assert!(area.contains_rect(*pane) && pane.is_positive());
                    for other in &panes[..i] {
                        assert!(!pane.intersects(*other));
                        assert!(!pane.expand(0.5).intersect(other.expand(0.5)).is_positive());
                    }
                    covered += pane.expand(0.5).area();
                }
                assert_eq!(covered, area.expand(0.5).area());
                let rows = panes
                    .iter()
                    .map(|pane| if tall { pane.left() } else { pane.top() })
                    .collect::<Vec<_>>();
                let widths = rows.chunk_by(|a, b| a == b).map(<[_]>::len).collect::<Vec<_>>();
                assert!(widths.is_sorted_by(|a, b| a >= b));
                assert!(widths[0] - widths.last().unwrap() <= 1);
                assert_eq!(widths[0], (count as f32).sqrt().ceil() as usize);
            }
        }
    }
}
