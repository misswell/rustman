//! Review and edit private Postman fields without executing imported scripts.

use crate::app::AppState;
use crate::message::{Message, SidebarMsg};
use crate::state::postman::{Editor, Field, PostmanMsg as Msg, Template};
use crate::ui::theme::{MONO, SPACE_MD, SPACE_XS, Tokens, text_sm};
use crate::ui::widgets::shortcut_guard::editor_binding;
use iced::widget::{Space, button, column, container, row, text, text_editor};
use iced::{Element, Length};

pub(in crate::ui::layout) fn view<'a>(
    state: &'a AppState,
    editor: &'a Editor,
) -> Element<'a, Message> {
    let t = state.tokens();
    fn message(msg: Msg) -> Message {
        Message::Sidebar(SidebarMsg::Postman(msg))
    }
    let tabs = [
        (Field::Description, t.tr("Description", "描述")),
        (Field::Scripts, t.tr("Scripts", "脚本")),
        (Field::Examples, t.tr("Examples", "响应示例")),
        (Field::Variables, t.tr("Variables", "集合变量")),
        (Field::Auth, t.tr("Auth", "认证")),
    ];
    let tab_bar = tabs
        .iter()
        .fold(row![].spacing(SPACE_XS), |row, &(field, label)| {
            row.push(
                button(text(label).size(text_sm()))
                    .style(crate::ui::styles::ghost_button)
                    .on_press(message(Msg::Select(field))),
            )
        });

    let Some(draft) = editor.current() else {
        return super::Dialog {
            width: super::WIDE,
            title: super::title(t, t.tr("Postman metadata", "Postman 元数据")),
            subtitle: Some(super::paragraph(
                t,
                t.tr(
                    "Private migration data stays out of Git and default exports.",
                    "迁移所需的私有数据不会进入 Git 或默认导出。",
                ),
            )),
            body: text(t.tr("Unknown field", "未知字段")).into(),
            footer: Vec::new(),
            dismiss: message(Msg::Close),
        }
        .view(t);
    };

    let field_tabs = matches!(
        editor.target,
        crate::state::sidebar::RenameTarget::Collection { .. }
            | crate::state::sidebar::RenameTarget::Group { .. }
    );
    let mut controls = row![tab_bar].spacing(SPACE_MD);
    if field_tabs && draft.content.is_none() {
        controls = controls.push(
            button(text(t.tr("Reveal", "显示")).size(text_sm())).on_press(message(Msg::Reveal)),
        );
    }

    let field_text: Element<'a, Message> = match &draft.content {
        Some(content) if editor.visible => text_editor(content)
            .key_binding(editor_binding)
            .font(MONO)
            .size(text_sm())
            .height(Length::Fixed(340.0))
            .on_action(|action| message(Msg::Edit(action)))
            .into(),
        Some(content) => text_editor(content)
            .key_binding(editor_binding)
            .font(MONO)
            .size(text_sm())
            .height(Length::Fixed(340.0))
            .into(),
        None => container(
            column![
                text(t.tr("This section is hidden.", "此部分已隐藏。")).size(text_sm()),
                text(t.tr(
                    "Reveal it only when nobody is looking over your shoulder.",
                    "仅在无人旁观时显示。"
                ))
                .size(text_sm()),
            ]
            .spacing(SPACE_XS),
        )
        .height(Length::Fixed(340.0))
        .into(),
    };

    let mut templates = row![].spacing(SPACE_XS);
    if draft.content.is_some() {
        for (label, template) in templates_for(editor.selected, t) {
            templates = templates
                .push(button(text(label).size(text_sm())).on_press(message(Msg::Insert(template))));
        }
    }
    let error = editor
        .error
        .map(|error| super::note(error, t.on_raised.status.error));
    let body = column![
        controls,
        field_text,
        templates,
        error.unwrap_or_else(|| Space::new().height(0).into()),
    ]
    .spacing(SPACE_MD)
    .into();

    let picker = match &editor.target {
        crate::state::sidebar::RenameTarget::Collection { .. } => t.tr("collection", "集合"),
        crate::state::sidebar::RenameTarget::Group { .. } => t.tr("folder", "文件夹"),
        crate::state::sidebar::RenameTarget::Request { .. } => t.tr("request", "请求"),
        crate::state::sidebar::RenameTarget::Environment { .. } => t.tr("environment", "环境"),
    };
    super::Dialog {
        width: super::WIDE,
        title: super::title(t, format!("{} · {picker}", editor.name)),
        subtitle: Some(super::paragraph(
            t,
            t.tr(
                "Changes preserve the original Postman document and are saved atomically.",
                "修改会保留原始 Postman 文档，并以原子方式保存。",
            ),
        )),
        body,
        footer: vec![
            super::cancel(t, t.tr("Close", "关闭"), message(Msg::Close)),
            super::confirm(
                t,
                if editor.saving {
                    t.tr("Saving…", "正在保存…")
                } else {
                    t.tr("Save", "保存")
                },
                (!editor.saving && draft.dirty).then(|| message(Msg::Save)),
            ),
        ],
        dismiss: message(Msg::Close),
    }
    .view(t)
}

fn templates_for(field: Field, t: &'static Tokens) -> Vec<(&'static str, Template)> {
    match field {
        Field::Scripts => vec![
            (t.tr("Pre-request", "请求前"), Template::PreRequest),
            (t.tr("Test", "测试"), Template::Test),
        ],
        Field::Examples => vec![(t.tr("Example", "示例"), Template::Example)],
        Field::Variables => vec![(t.tr("Variable", "变量"), Template::Variable)],
        Field::Auth => vec![
            (t.tr("Inherit", "继承"), Template::Inherit),
            (t.tr("No auth", "无认证"), Template::NoAuth),
            (t.tr("Bearer", "Bearer"), Template::Bearer),
            (t.tr("Basic", "Basic"), Template::Basic),
            (t.tr("API key", "API Key"), Template::ApiKey),
        ],
        Field::Description | Field::ItemDescription => Vec::new(),
    }
}
