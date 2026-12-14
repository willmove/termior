//! Logical lines can span physical rows. Store grid endpoints, including
//! wide-cell padding, instead of treating Unicode scalar counts as columns.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Hit {
    start: TerminalPoint,
    end: TerminalPoint,
}

pub(super) struct Highlight {
    pub line: usize,
    pub char_range: std::ops::Range<usize>,
    pub active: bool,
}

#[derive(Default)]
pub(super) struct GridSearch {
    hits: Vec<Hit>,
    pub origin: Option<usize>,
    cancel: Arc<AtomicBool>,
    task: Option<Task<()>>,
}

impl Drop for GridSearch {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl GridSearch {
    pub fn restore(&mut self, term: &mut Term<TerminalEventProxy>) {
        if let Some(offset) = self.origin.take() {
            set_offset(term, offset);
        }
        *self = Self::default();
    }

    pub fn copy<T>(&self, index: usize, term: &Term<T>) -> Option<String> {
        let hit = self.hits.get(index)?;
        if hit.start.line < term.topmost_line()
            || hit.end.line > term.bottommost_line()
            || hit.end.column >= Column(term.columns())
        {
            return None;
        }
        Some(term.bounds_to_string(hit.start, hit.end))
    }

    pub fn visible<T>(&self, current: usize, term: &Term<T>) -> Vec<Highlight> {
        let mut marks = vec![];
        if self.hits.is_empty() {
            return marks;
        }
        let top = -(term.grid().display_offset() as i32);
        let bottom = top + term.screen_lines() as i32 - 1;
        let first = self.hits.partition_point(|h| h.end.line.0 < top);
        for (i, h) in self.hits.iter().enumerate().skip(first) {
            if h.start.line.0 > bottom {
                break;
            }
            for row in top.max(h.start.line.0)..=bottom.min(h.end.line.0) {
                let start = if row == h.start.line.0 {
                    h.start.column.0
                } else {
                    0
                };
                let end = if row == h.end.line.0 {
                    h.end.column.0 + 1
                } else {
                    term.columns()
                };
                marks.push(Highlight {
                    line: (row - top) as usize,
                    char_range: start..end,
                    active: i == current,
                });
            }
        }
        marks
    }
}

fn set_offset<T: alacritty_terminal::event::EventListener>(term: &mut Term<T>, offset: usize) {
    let delta = offset.min(term.history_size()) as i32 - term.grid().display_offset() as i32;
    term.scroll_display(Scroll::Delta(delta));
}

fn scan<T>(
    grid: &FairMutex<Term<T>>,
    query: &str,
    case_sensitive: bool,
    cancel: &AtomicBool,
) -> Vec<Hit> {
    if query.is_empty() {
        return vec![];
    }
    let Ok(regex) = regex::RegexBuilder::new(&regex::escape(query))
        .case_insensitive(!case_sensitive)
        .build()
    else {
        return vec![];
    };
    let (mut row, bottom, cols) = {
        let term = grid.lock();
        (
            term.topmost_line().0,
            term.bottommost_line().0,
            term.columns(),
        )
    };
    let mut hits = vec![];
    let mut text = String::new();
    // (byte start, grid bounds) for each base glyph and its combining marks.
    let mut cells: Vec<(usize, Hit)> = vec![];
    while row <= bottom {
        if cancel.load(Ordering::Relaxed) {
            return vec![];
        }
        let term = grid.lock();
        if term.columns() != cols
            || row < term.topmost_line().0
            || bottom != term.bottommost_line().0
        {
            return vec![];
        }
        let batch_end = bottom.min(row + 63);
        while row <= batch_end {
            let line = &term.grid()[Line(row)];
            for col in 0..cols {
                let c = &line[Column(col)];
                if c.flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                let width = usize::from(c.flags.contains(Flags::WIDE_CHAR));
                cells.push((
                    text.len(),
                    Hit {
                        start: TerminalPoint::new(Line(row), Column(col)),
                        end: TerminalPoint::new(Line(row), Column((col + width).min(cols - 1))),
                    },
                ));
                text.push(c.c);
                if let Some(zero) = c.zerowidth() {
                    text.extend(zero);
                }
            }
            if row == bottom || !line[Column(cols - 1)].flags.contains(Flags::WRAPLINE) {
                for m in regex.find_iter(text.trim_end_matches(' ')) {
                    let start = cells.partition_point(|(b, _)| *b <= m.start()) - 1;
                    let end = cells.partition_point(|(b, _)| *b < m.end()) - 1;
                    hits.push(Hit {
                        start: cells[start].1.start,
                        end: cells[end].1.end,
                    });
                }
                text.clear();
                cells.clear();
            }
            row += 1;
        }
    }
    hits
}

impl TerminalView {
    pub(super) fn update_search(&mut self, cx: &mut Context<Self>) {
        self.search.cancel.store(true, Ordering::Relaxed);
        self.search.task = None;
        self.search.hits.clear();
        self.search_overlay.set_results(0);
        if !self.search_overlay.visible {
            return;
        }
        let query = self.search_overlay.query.clone();
        if query.is_empty() {
            if let Some(offset) = self.search.origin {
                set_offset(&mut self.term.lock(), offset);
                self.cached_frame = None;
            }
            return;
        }
        let grid = self.term.clone();
        let case_sensitive = self.search_overlay.options.case_sensitive;
        let cancel = Arc::new(AtomicBool::new(false));
        self.search.cancel = cancel.clone();
        self.search.task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(65))
                .await;
            let worker = cancel.clone();
            let hits = cx
                .background_executor()
                .spawn(async move { scan(&grid, &query, case_sensitive, &worker) })
                .await;
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let _ = view.update(cx, |v, cx| {
                v.search_overlay.set_results(hits.len());
                v.search.hits = hits;
                v.reveal_hit();
                cx.notify();
            });
        }));
    }

    pub(super) fn reveal_hit(&mut self) {
        let Some(hit) = self.search.hits.get(self.search_overlay.current) else {
            return;
        };
        let mut term = self.term.lock();
        let offset = (term.screen_lines() as i32 / 2 - hit.start.line.0).max(0) as usize;
        set_offset(&mut term, offset);
        self.cached_frame = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    #[test]
    fn full_history_search_maps_cells_wraps_and_restores() {
        let size = TermSize {
            columns: 24,
            screen_lines: 5,
        };
        let mut term = Term::new(
            TermConfig {
                scrolling_history: 50_000,
                ..Default::default()
            },
            &size,
            VoidListener,
        );
        let mut parser = Processor::<StdSyncHandler>::default();
        for i in 0..50_000 {
            let line = match i {
                0 => "中e\u{301}MARK-one\r\n",
                25_000 => "1234567890123456789012MARK-二\r\n",
                49_999 => "末MARK-end\r\n",
                _ => "line\r\n",
            };
            parser.advance(&mut term, line.as_bytes());
        }
        set_offset(&mut term, 517);
        let grid = FairMutex::new(term);
        let cancel = AtomicBool::new(false);
        let hits = scan(&grid, "mark-", false, &cancel);
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].start.column.0, 3);
        assert_eq!(hits[1].start.line.0 + 1, hits[1].end.line.0);
        let mut search = GridSearch::default();
        search.hits = hits;
        let mut term = grid.lock();
        let orig = term.grid().display_offset();
        for (idx, h) in search.hits.iter().enumerate() {
            set_offset(&mut term, (-h.start.line.0).max(0) as usize);
            assert_eq!(search.copy(idx, &term).as_deref(), Some("MARK-"));
            assert_eq!(
                search.visible(idx, &term).len(),
                if idx == 1 { 2 } else { 1 }
            );
        }
        set_offset(&mut term, orig);
        assert_eq!(term.grid().display_offset(), 517);
        drop(term);
        let mixed = scan(&grid, "中e\u{301}", true, &cancel);
        assert_eq!(mixed[0].end.column.0, 2);
        cancel.store(true, Ordering::Relaxed);
        assert!(scan(&grid, "line", true, &cancel).is_empty());
    }
}
