//! Where everything is on the screen, for drawing and for mouse clicks.

pub const MIN_WIDTH: u32 = 60;
pub const MIN_HEIGHT: u32 = 16;
/// Three presets, the choice to replace the originals, and where results go.
const OPTIONS: u32 = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Area {
    pub fn contains(self, x: i32, y: i32) -> bool {
        (self.x..self.x + self.width as i32).contains(&x)
            && (self.y..self.y + self.height as i32).contains(&y)
    }
}

/// The areas inside the borders.
#[derive(Clone, Copy, Debug, Default)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub files: Area,
    /// The line below the file list.
    pub summary: Area,
    pub actions: Area,
    pub options: Area,
    pub queue: Area,
    /// The last line of the screen, outside the frame.
    pub hints: Area,
}

impl Layout {
    /// `None` if the terminal is too small.
    pub fn new(width: u32, height: u32) -> Option<Self> {
        if width < MIN_WIDTH || height < MIN_HEIGHT {
            return None;
        }
        // Three borders. The file list gets a bit more than half.
        let left = (width - 3) * 11 / 20;
        let right = width - 3 - left;
        // Two borders, the hints, and the border above the queue.
        let inner = height - 4;
        let queue = (inner / 4).max(4);
        let upper = inner - queue;
        let area = |x: u32, y: u32, width, height| Area {
            x: x as i32,
            y: y as i32,
            width,
            height,
        };
        Some(Self {
            width,
            height,
            files: area(1, 1, left, upper - 1),
            summary: area(1, upper, left, 1),
            actions: area(left + 2, 1, right, upper - OPTIONS - 1),
            options: area(left + 2, upper - OPTIONS + 1, right, OPTIONS),
            queue: area(1, upper + 2, width - 2, queue),
            hints: area(0, height - 1, width, 1),
        })
    }
}

/// The first visible row of a list, so that the cursor stays visible.
pub fn scroll(top: usize, cursor: usize, rows: usize, len: usize) -> usize {
    let top = top.min(len.saturating_sub(rows));
    top.clamp((cursor + 1).saturating_sub(rows), cursor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_fill_the_screen() {
        let layout = Layout::new(80, 24).unwrap();
        assert_eq!(layout.files.width + layout.actions.width + 3, 80);
        assert_eq!(layout.summary.y, 15);
        assert_eq!((layout.queue.y, layout.queue.height), (17, 5));
        assert_eq!(layout.hints.y, 23);
        assert!(Layout::new(59, 24).is_none());
    }

    #[test]
    fn scrolls_only_when_needed() {
        assert_eq!(scroll(0, 9, 10, 50), 0);
        assert_eq!(scroll(0, 10, 10, 50), 1);
        assert_eq!(scroll(20, 5, 10, 50), 5);
        assert_eq!(scroll(40, 0, 10, 3), 0);
    }
}
