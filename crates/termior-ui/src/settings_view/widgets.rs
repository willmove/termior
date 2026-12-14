//! 设置页共用的区块、按钮与下拉。

use super::*;

impl SettingsView {
    pub(super) fn toggle_select_menu(&mut self, menu: SelectMenu, cx: &mut Context<Self>) {
        self.select_menu = (self.select_menu != Some(menu)).then_some(menu);
        cx.notify();
    }

    pub(super) fn section(
        &self,
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
        children: impl IntoIterator<Item = AnyElement>,
    ) -> AnyElement {
        let p = &self.palette;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_lg().child(title.into()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(crate::ui::muted(p))
                            .child(description.into()),
                    ),
            )
            .children(children)
            .into_any_element()
    }

    pub(super) fn button(
        label: impl Into<SharedString>,
        id: impl Into<gpui::ElementId>,
        p: &termior_theme::ResolvedPalette,
    ) -> gpui::component::button::Button {
        crate::ui::button(id, label, crate::ui::ButtonKind::Subtle, p)
            .px_3()
            .py_2()
            .text_sm()
    }

    pub(super) fn select_button(
        label: impl Into<SharedString>,
        value: impl Into<SharedString>,
        id: impl Into<gpui::ElementId>,
        open: bool,
        p: &termior_theme::ResolvedPalette,
    ) -> gpui::component::button::Button {
        let label = label.into();
        Self::button(value, id, p)
            .w(px(360.))
            .justify_between()
            .accessibility_label(label.clone())
            .aria_expanded(open)
            .dropdown_caret(true)
            .child(gpui::component::label::Label::new(label).text_color(crate::ui::muted(p)))
    }

    pub(super) fn select_option(
        label: impl Into<SharedString>,
        id: impl Into<gpui::ElementId>,
        selected: bool,
        p: &termior_theme::ResolvedPalette,
    ) -> gpui::component::list::ListItem {
        gpui::component::list::ListItem::new(id)
            .selected(selected)
            .confirmed(selected)
            .w_full()
            .px_3()
            .py_2()
            .text_sm()
            .text_color(crate::ui::color(p.foreground))
            .child(gpui::component::label::Label::new(label))
    }
}
