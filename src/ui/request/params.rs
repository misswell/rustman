//! The Params tab: a key-value table kept in sync with the URL's query.

use iced::Element;

use crate::message::{Message, RequestMsg};
use crate::state::tabs::RequestTabState;
use crate::ui::components::kv_table::{Actions, Row, TableLayout, expanded_value_editor, kv_table};
use crate::ui::theme::Tokens;
use crate::ui::widgets::kv_table as bulk;

const HELP: &str =
    "Query parameters stay in sync with the URL. Type ?key=value there, or add a row here.";

const ACTIONS: Actions<Message> = Actions {
    resize: |p| Message::Layout(crate::message::LayoutMsg::KeyPercentChanged(p)),
    toggle: |i| Message::Request(RequestMsg::ParamToggled(i)),
    key: |i, s| Message::Request(RequestMsg::ParamKeyChanged(i, s)),
    value: |i, s| Message::Request(RequestMsg::ParamValueChanged(i, s)),
    remove: |i| Message::Request(RequestMsg::ParamRemoved(i)),
    append: |field, s| Message::Request(RequestMsg::ParamAppended(field, s)),
    paste: Message::pasted,
    expand_value: |id| Message::Request(RequestMsg::ParamValueEditStarted(id)),
};

pub fn view<'a>(
    tab: &'a RequestTabState,
    t: &'a Tokens,
    layout: TableLayout,
) -> Element<'a, Message> {
    if let Some(content) = &tab.params_bulk {
        return bulk::bulk_panel(
            content,
            |a| Message::Request(RequestMsg::ParamsBulkEdited(a)),
            Message::Request(RequestMsg::ParamsBulkToggle),
        );
    }
    let editing = tab.param_value_editor.as_ref();
    let rows = tab
        .params
        .iter()
        .map(|p| {
            let value = std::borrow::Cow::Borrowed(p.value.as_str());
            let value_editor = editing.filter(|editor| editor.row == p.id).map(|editor| {
                expanded_value_editor(
                    &p.id,
                    value.clone(),
                    &editor.content,
                    t,
                    Message::Request(RequestMsg::ParamValueEditStarted(p.id.clone())),
                    Message::Request(RequestMsg::ParamValueEditEnded(p.id.clone())),
                    |row, action| Message::Request(RequestMsg::ParamValueEdited(row, action)),
                )
            });
            Row {
                id: p.id.as_str(),
                enabled: p.enabled,
                key: std::borrow::Cow::Borrowed(p.key.as_str()),
                value,
                value_editor,
                suffix: None,
            }
        })
        .collect();
    kv_table(
        t,
        rows,
        layout,
        ACTIONS,
        t.tr("Add parameter", "添加参数"),
        Some(t.tr(
            HELP,
            "查询参数与 URL 保持同步。可在 URL 中输入 ?key=value，或在此添加一行。",
        )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::request::KeyValue;
    use crate::ui::theme::{UI_FONT, table_row_height, text_md};
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::operation::{self, Operation, Outcome};
    use iced::{Pixels, Rectangle, Size};
    use iced_runtime::user_interface::{Cache, UserInterface};

    struct EditorBounds {
        id: iced::widget::Id,
        bounds: Option<Rectangle>,
    }

    impl Operation<Rectangle> for EditorBounds {
        fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation<Rectangle>)) {
            if self.bounds.is_none() {
                children(&mut operation::black_box(self));
            }
        }

        fn focusable(
            &mut self,
            id: Option<&iced::widget::Id>,
            bounds: Rectangle,
            _: &mut dyn iced::advanced::widget::operation::Focusable,
        ) {
            if id == Some(&self.id) {
                self.bounds = Some(bounds);
            }
        }

        fn finish(&self) -> Outcome<Rectangle> {
            self.bounds.map_or(Outcome::None, Outcome::Some)
        }
    }

    #[test]
    fn the_explicitly_expanded_param_value_wraps_into_a_taller_row() {
        let mut tab = RequestTabState::new();
        let value = "v".repeat(200);
        tab.params.push(KeyValue {
            id: "p".into(),
            key: "filter".into(),
            value: value.clone(),
            enabled: true,
        });
        tab.param_value_editor = Some(crate::state::tabs::ValueEditor::open("p", &value));
        let t = Tokens::for_theme(0);
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            UI_FONT,
            Pixels(text_md()),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            view(&tab, t, TableLayout::new(700.0, None)),
            Size::new(700.0, 400.0),
            Cache::default(),
            &mut renderer,
        );
        let mut probe = EditorBounds {
            id: crate::ui::components::kv_table::value_editor_id("p"),
            bounds: None,
        };
        ui.operate(&renderer, &mut operation::black_box(&mut probe));
        let Outcome::Some(wrapped) = probe.finish() else {
            panic!("the expanded value editor is on screen");
        };
        assert!(
            wrapped.height > table_row_height(),
            "a wrapped value needs more than one table row: {wrapped:?}"
        );
    }
}
