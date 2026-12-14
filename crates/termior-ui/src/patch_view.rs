//! Shared read-only presentation. Git patches and AI acceptance IDs stay in
//! the caller, so display mode and line selection cannot alter the operation.
use gpui::component::scroll::ScrollableElement as _;
use gpui::{
    base::ElementExt,
    component::diff::{Diff, DiffFile, DiffMode, DiffState},
    div,
    prelude::*,
    px, App, Entity, SharedString,
};

pub(crate) enum PatchView {
    Structured(Entity<DiffState>),
    // Metadata, binary changes and non-standard Git output remain reviewable.
    Raw(SharedString),
}

impl PatchView {
    pub(crate) fn new(patch: &str, cx: &mut App) -> Self {
        match DiffFile::parse(patch) {
            Ok(files) if !files.is_empty() => {
                Self::Structured(cx.new(|cx| DiffState::new(files, cx)))
            }
            _ => Self::Raw(patch.to_owned().into()),
        }
    }

    pub(crate) fn render(&self, id: &'static str) -> gpui::AnyElement {
        let pane = div()
            .id(id)
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .font_family(crate::monospace_font::default_family())
            .text_sm();
        match self {
            Self::Structured(state) => {
                let measured = state.clone();
                pane.relative()
                    .on_prepaint(move |bounds, window, cx| {
                        let mode = if bounds.size.width >= px(960.) {
                            DiffMode::Split
                        } else {
                            DiffMode::Unified
                        };
                        if measured.read(cx).mode() != mode {
                            window.defer(cx, move |_, cx| {
                                measured.update(cx, |diff, cx| diff.set_mode(mode, cx))
                            });
                        }
                    })
                    .child(Diff::new(state).line_number(true).sticky_header(true))
                    .into_any_element()
            }
            Self::Raw(text) => pane
                .overflow_scrollbar()
                .p_3()
                .child(text.clone())
                .into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui::test]
    fn review_multiple_files_and_non_patch_fallback(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            termior_ui_kit::init(cx);
            let patch = "--- a.rs\n+++ a.rs\n@@ -1,2 +1,2 @@\n a\n-b\n+c\n--- b.rs\n+++ b.rs\n@@ -0,0 +1,1 @@\n+a\n";
            let PatchView::Structured(diff) = PatchView::new(patch, cx) else {
                panic!("valid review must use Kit Diff");
            };
            assert_eq!(diff.read(cx).files().len(), 2);
            assert!(matches!(PatchView::new("unknown metadata", cx), PatchView::Raw(_)));
        });
    }
}
