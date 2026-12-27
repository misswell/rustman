use iced::{
    Background, Border, Color, Element, Length,
    widget::{Space, button, checkbox, column, container, row, scrollable, text},
};

use crate::{
    domain::request::{BodyType, FormField, FormFieldType},
    message::{Message, RequestMsg},
    state::tabs::RequestTabState,
    ui::{
        components::kv_table::checkbox_style,
        icons,
        theme::{Palette, Tokens},
        widgets::shortcut_guard::guard_code_editor,
    },
};

pub fn view<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let content = body_content(tab, t);
    let Some(progress) = tab.upload_progress.filter(|_| tab.is_loading) else {
        return content;
    };
    let size = |bytes| rustman_core::text::human_size(usize::try_from(bytes).unwrap_or(usize::MAX));
    let fraction = if progress.total == 0 {
        1.0
    } else {
        (progress.sent as f64 / progress.total as f64) as f32
    };
    let label = if progress.sent == progress.total {
        t.tr("Uploaded", "已上传")
    } else {
        t.tr("Uploading", "正在上传")
    };
    column![
        container(
            row![
                text(format!(
                    "{label} {} / {}",
                    size(progress.sent),
                    size(progress.total)
                ))
                .size(crate::ui::theme::scaled_px(12.0))
                .color(Palette::text()),
                iced::widget::progress_bar(0.0..=1.0, fraction)
                    .length(Length::Fill)
                    .girth(5),
                button(text(t.tr("Cancel", "取消")).size(crate::ui::theme::scaled_px(12.0)))
                    .style(iced::widget::button::text)
                    .on_press(Message::Request(RequestMsg::Abort)),
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center)
        )
        .padding([4, 10]),
        content,
    ]
    .height(Length::Fill)
    .into()
}

fn body_content<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    if let Some((size, preview)) = &tab.body_preview
        && matches!(
            tab.body_type,
            BodyType::Json | BodyType::Text | BodyType::Xml | BodyType::Html
        )
    {
        let info = format!(
            "{}  ·  {}",
            rustman_core::text::human_size(*size),
            t.tr(
                "Preview only · sends the full body",
                "仅预览开头，发送和保存使用完整正文"
            )
        );
        return column![
            row![
                text(info)
                    .size(crate::ui::theme::text_sm())
                    .color(t.text_muted),
                Space::new().width(Length::Fill),
                crate::ui::components::button::button(
                    t,
                    t.tr("Edit full body", "编辑完整正文"),
                    crate::ui::components::button::Variant::Secondary,
                    crate::ui::components::button::Size::Compact
                )
                .on_press(Message::Workbench(
                    crate::state::workbench::Action::EditLargeBody
                ))
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
            scrollable(
                text(preview)
                    .font(crate::ui::theme::MONO)
                    .size(crate::ui::theme::text_sm())
            )
        ]
        .padding([8, 12])
        .spacing(8)
        .height(Length::Fill)
        .into();
    }
    match tab.body_type {
        BodyType::None => container(
            column![
                text(t.tr("No body", "无请求体"))
                    .size(crate::ui::theme::scaled_px(13.0))
                    .color(Palette::text_muted()),
                text(t.tr(
                    "Pick a body type at the end of the tab bar",
                    "请在标签栏右侧选择请求体类型"
                ))
                .size(crate::ui::theme::scaled_px(11.0))
                .color(Palette::text_subtle()),
            ]
            .spacing(4)
            .align_x(iced::Alignment::Center),
        )
        .center_x(Length::Fill)
        .padding([24, 8])
        .into(),

        BodyType::Json | BodyType::Text | BodyType::Xml | BodyType::Html => guard_code_editor(
            tab.body_editor
                .view()
                .map(|m| Message::Request(RequestMsg::BodyEdited(m))),
        ),

        BodyType::Binary => {
            let name = &tab.uploads.binary_name;
            let label = if tab.uploads.binary.is_some() {
                t.tr("Change file…", "更换文件…")
            } else if name.is_empty() {
                t.tr("Choose file…", "选择文件…")
            } else {
                t.tr("Select again…", "重新选择…")
            };
            let mut picker = row![
                button(text(label).size(crate::ui::theme::scaled_px(12.0)))
                    .on_press(Message::Request(RequestMsg::BinaryPickFile)),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center);
            if !name.is_empty() {
                picker = picker
                    .push(
                        text(name.as_str())
                            .size(crate::ui::theme::scaled_px(12.0))
                            .color(Palette::text()),
                    )
                    .push(
                        button(icons::close().size(crate::ui::theme::scaled_px(11.0)))
                            .style(iced::widget::button::text)
                            .on_press(Message::Request(RequestMsg::BinaryClear)),
                    );
            }
            container(column![
                picker,
                text(t.tr("Streams the file as the request body. Reopen the request to select the file again.",
                    "直接流式发送文件内容。重新打开请求后需再次选择文件。"))
                    .size(crate::ui::theme::scaled_px(11.0)).color(Palette::text_muted()),
            ].spacing(10)).padding(16).into()
        }

        BodyType::FormData | BodyType::UrlEncoded => form_data_view(tab, t),

        BodyType::GraphQL => {
            // Postman's layout: query on top, variables underneath. Both panes
            // are code editors, so both keep their own undo history and the
            // shared gutter/theme look.
            let query: Element<Message> = guard_code_editor(
                tab.body_editor
                    .view()
                    .map(|m| Message::Request(RequestMsg::BodyEdited(m))),
            );
            let variables: Element<Message> = guard_code_editor(
                tab.graphql_variables_editor
                    .view()
                    .map(|m| Message::Request(RequestMsg::GraphQLVariablesEdited(m))),
            );

            let refresh = button(
                text(if tab.graphql_schema_loading {
                    t.tr("Loading schema…", "正在加载 Schema…")
                } else if tab.graphql_schema.is_some() {
                    t.tr("Refresh schema", "刷新 Schema")
                } else {
                    t.tr("Load schema", "加载 Schema")
                })
                .size(crate::ui::theme::scaled_px(12.0)),
            )
            .style(iced::widget::button::text)
            .padding([3, 6]);
            let refresh = if tab.graphql_schema_loading {
                refresh
            } else {
                refresh.on_press(Message::Request(RequestMsg::GraphQLSchemaRefresh))
            };
            let schema_status: Element<'_, Message> = if let Some(error) = &tab.graphql_schema_error
            {
                text(error)
                    .size(crate::ui::theme::scaled_px(11.0))
                    .color(Palette::error())
                    .into()
            } else if let Some(schema) = &tab.graphql_schema {
                text(format!(
                    "{} · {} types",
                    schema.query_type,
                    schema.types.len()
                ))
                .size(crate::ui::theme::scaled_px(11.0))
                .color(Palette::text_muted())
                .into()
            } else {
                text(t.tr(
                    "Load the schema to browse fields and documentation.",
                    "加载 Schema 后可浏览字段与文档。",
                ))
                .size(crate::ui::theme::scaled_px(11.0))
                .color(Palette::text_subtle())
                .into()
            };

            let mut explorer = column![].spacing(4);
            for candidate in tab.graphql_candidates.iter().take(10) {
                let type_name = candidate.type_name.as_deref().unwrap_or("");
                explorer = explorer.push(
                    button(
                        text(format!("{}  {type_name}", candidate.name))
                            .size(crate::ui::theme::scaled_px(11.0))
                            .color(Palette::text()),
                    )
                    .style(iced::widget::button::text)
                    .padding([2, 4])
                    .on_press(Message::Request(
                        RequestMsg::GraphQLCandidateSelected(candidate.name.clone()),
                    )),
                );
            }
            if let Some(schema) = &tab.graphql_schema {
                for (name, ty) in schema
                    .types
                    .iter()
                    .filter(|(name, _)| !name.starts_with("__"))
                {
                    let fields = ty
                        .fields
                        .as_ref()
                        .map(|fields| {
                            fields
                                .iter()
                                .take(10)
                                .map(|field| field.name.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .or_else(|| {
                            ty.enum_values.as_ref().map(|values| {
                                values
                                    .iter()
                                    .take(10)
                                    .map(|value| value.name.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                        })
                        .unwrap_or_default();
                    explorer = explorer.push(
                        text(format!("{name}  {fields}"))
                            .size(crate::ui::theme::scaled_px(10.0))
                            .color(Palette::text_muted()),
                    );
                }
            }
            for diagnostic in tab.graphql_diagnostics.iter().take(32) {
                explorer = explorer.push(
                    button(
                        text(format!(
                            "{}:{}  {}",
                            diagnostic.position.line,
                            diagnostic.position.column,
                            diagnostic.message
                        ))
                        .size(crate::ui::theme::scaled_px(10.0)),
                    )
                    .style(iced::widget::button::text)
                    .padding([2, 4])
                    .on_press(Message::Request(
                        RequestMsg::GraphQLDiagnosticSelected(
                            diagnostic.position.line,
                            diagnostic.position.column,
                        ),
                    )),
                );
            }
            if let Some(documentation) = &tab.graphql_documentation {
                explorer = explorer.push(
                    container(
                        column![
                            text(format!(
                                "{}  {}",
                                documentation.name,
                                documentation.type_name.as_deref().unwrap_or("")
                            ))
                            .size(crate::ui::theme::scaled_px(11.0))
                            .color(Palette::text()),
                            text(
                                documentation
                                    .description
                                    .as_deref()
                                    .unwrap_or(t.tr("No documentation", "暂无文档"),)
                            )
                            .size(crate::ui::theme::scaled_px(10.0))
                            .color(Palette::text_muted()),
                        ]
                        .spacing(2),
                    )
                    .padding([5, 6]),
                );
            }

            column![
                row![
                    pane_label(t.tr("Query", "查询")),
                    Space::new().width(Length::Fill),
                    refresh,
                ]
                .align_y(iced::Alignment::Center),
                row![
                    container(query)
                        .height(Length::FillPortion(3))
                        .width(Length::FillPortion(3)),
                    container(scrollable(column![schema_status, explorer].spacing(8)))
                        .height(Length::FillPortion(3))
                        .width(Length::FillPortion(2))
                        .padding([6, 8])
                        .style(|_| iced::widget::container::Style {
                            background: Some(Background::Color(Palette::surface_high())),
                            border: Border {
                                color: Palette::border_subtle(),
                                width: 1.0,
                                radius: 4.0.into(),
                            },
                            ..Default::default()
                        }),
                ]
                .spacing(6)
                .height(Length::FillPortion(3)),
                pane_label(t.tr("Variables", "变量")),
                container(variables)
                    .height(Length::FillPortion(2))
                    .width(Length::Fill),
            ]
            .spacing(0)
            .height(Length::Fill)
            .into()
        }
    }
}

/// Expand + copy buttons for a form row, shown only when the value is in
/// preview mode (too big/multiline for an inline input). Small values stay
/// directly editable/selectable, so they need neither.
fn preview_actions<'a>(tab: &'a RequestTabState, field: &'a FormField) -> Element<'a, Message> {
    let is_preview = field.field_type == FormFieldType::Text
        && !crate::ui::request::cell::is_inline(&field.value);
    if !is_preview {
        return Space::new().width(0).into();
    }
    let expanded = tab.form_viewers.contains_key(&field.id);
    row![
        button(
            (if expanded {
                icons::chevron_down()
            } else {
                icons::chevron_right()
            })
            .size(crate::ui::theme::scaled_px(10.0))
            .color(Palette::text_muted())
        )
        .on_press(Message::Request(RequestMsg::FormValueExpandToggled(
            field.id.clone()
        )))
        .style(iced::widget::button::text)
        .padding([3, 4]),
        button(
            icons::copy()
                .size(crate::ui::theme::scaled_px(10.0))
                .color(Palette::text_muted())
        )
        .on_press(Message::Request(RequestMsg::FormValueCopy(
            field.id.clone()
        )))
        .style(iced::widget::button::text)
        .padding([3, 4]),
    ]
    .spacing(0)
    .align_y(iced::Alignment::Center)
    .into()
}

/// Height of an expanded form value, in pixels. The page editor scrolls
/// internally, so the row never grows with the value.
const FORM_VIEWER_HEIGHT: f32 = 240.0;

/// Paged full-value editor under an expanded preview row. Pages reuse the
/// response viewer's windowing (`page_starts`), and the page itself renders in
/// the shared code-editor UI — selectable, searchable, scrollable and
/// editable — so working with everything costs one bounded page regardless of
/// value size. Edits write back into the field value at once.
fn form_value_viewer<'a>(
    tab: &'a RequestTabState,
    field: &'a FormField,
) -> Option<Element<'a, Message>> {
    let viewer = tab.form_viewers.get(&field.id)?;
    let count = viewer.page_count();
    let page = viewer.page().min(count - 1);
    let (start, end) = viewer.page_span(&field.value);
    let id = field.id.as_str();
    let editor: Element<'a, Message> =
        guard_code_editor(viewer.editor().view().map(move |editor_message| {
            Message::Request(RequestMsg::FormValueEdited(id.to_owned(), editor_message))
        }));

    let prev = button(
        icons::arrow_left()
            .size(crate::ui::theme::scaled_px(11.0))
            .color(Palette::text_muted()),
    )
    .padding([4, 6])
    .style(iced::widget::button::text);
    let prev = if page > 0 {
        prev.on_press(Message::Request(RequestMsg::FormValuePagePrev(
            id.to_owned(),
        )))
    } else {
        prev
    };
    let next = button(
        icons::arrow_right()
            .size(crate::ui::theme::scaled_px(11.0))
            .color(Palette::text_muted()),
    )
    .padding([4, 6])
    .style(iced::widget::button::text);
    let next = if page + 1 < count {
        next.on_press(Message::Request(RequestMsg::FormValuePageNext(
            id.to_owned(),
        )))
    } else {
        next
    };
    Some(
        container(
            column![
                row![
                    prev,
                    text(format!("Page {}/{}", page + 1, count))
                        .size(crate::ui::theme::scaled_px(10.0))
                        .color(Palette::text_muted()),
                    next,
                    Space::new().width(Length::Fill),
                    text(format!(
                        "{} of {}",
                        rustman_core::text::human_size(end - start),
                        rustman_core::text::human_size(field.value.len())
                    ))
                    .size(crate::ui::theme::scaled_px(10.0))
                    .color(Palette::text_subtle()),
                ]
                .spacing(4)
                .align_y(iced::Alignment::Center),
                container(editor)
                    .height(Length::Fixed(FORM_VIEWER_HEIGHT))
                    .width(Length::Fill),
            ]
            .spacing(4),
        )
        .style(|_| iced::widget::container::Style {
            background: Some(Background::Color(Palette::surface_high())),
            border: Border {
                color: Palette::border_subtle(),
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        })
        .padding([6, 8])
        .width(Length::Fill)
        .into(),
    )
}

/// Section header above a split pane (GraphQL's Query / Variables).
fn pane_label(label: &'static str) -> Element<'static, Message> {
    container(
        text(label)
            .size(crate::ui::theme::scaled_px(10.0))
            .color(Palette::text_muted()),
    )
    .style(|_| iced::widget::container::Style {
        background: Some(Background::Color(Palette::background())),
        ..Default::default()
    })
    .padding(iced::Padding {
        top: 3.0,
        right: 8.0,
        bottom: 3.0,
        left: 8.0,
    })
    .width(Length::Fill)
    .into()
}

fn form_data_view<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let fields = &tab.form_fields;
    let mut col = column![].spacing(0);
    let text_only = tab.body_type == BodyType::UrlEncoded;
    for (i, field) in fields
        .iter()
        .filter(|f| !text_only || f.field_type == FormFieldType::Text)
        .enumerate()
    {
        let id = field.id.as_str();
        let is_file = field.field_type == FormFieldType::File;
        let accent = Palette::accent();
        let muted = Palette::text_muted();

        let type_btn = button(
            text(if is_file {
                t.tr("File", "文件")
            } else {
                t.tr("Text", "文本")
            })
            .size(crate::ui::theme::scaled_px(10.0))
            .color(if is_file { accent } else { muted }),
        )
        .on_press(Message::Request(RequestMsg::FormFieldTypeToggled(
            id.to_owned(),
        )))
        .style(move |_, _| iced::widget::button::Style {
            background: if is_file {
                Some(Background::Color(Palette::accent_soft()))
            } else {
                None
            },
            text_color: if is_file { accent } else { muted },
            border: iced::Border {
                color: if is_file { accent } else { Color::TRANSPARENT },
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        })
        .padding([2, 6]);

        let type_widget: Element<Message> = if text_only {
            Space::new().width(0).into()
        } else {
            type_btn.into()
        };

        let value_widget: Element<Message> = if is_file {
            let label = match field.file_name.as_deref() {
                Some(name) if field.file_data.is_none() && !tab.uploads.fields.contains_key(id) => {
                    format!("{} {name}", t.tr("Select again…", "重新选择…"))
                }
                Some(name) => name.to_owned(),
                None => t.tr("Choose files…", "选择多个文件…").to_owned(),
            };
            row![
                button(
                    text(label)
                        .size(crate::ui::theme::scaled_px(11.0))
                        .color(Palette::text())
                )
                .on_press(Message::Request(RequestMsg::FormFieldPickFile(
                    id.to_owned()
                )))
                .style(|_, s| iced::widget::button::Style {
                    background: Some(Background::Color(
                        if matches!(s, iced::widget::button::Status::Hovered) {
                            Palette::surface_raised()
                        } else {
                            Palette::surface_high()
                        }
                    )),
                    text_color: Palette::text(),
                    border: iced::Border {
                        color: Palette::border_subtle(),
                        width: 1.0,
                        radius: 6.0.into()
                    },
                    ..Default::default()
                })
                .padding([4, 10])
                .width(Length::Fill),
            ]
            .width(Length::Fill)
            .into()
        } else {
            crate::ui::request::cell::text_cell(
                t.tr("Value", "值"),
                &field.value,
                12.0,
                [4, 6],
                Length::Fill,
                move |s| Message::Request(RequestMsg::FormFieldValueChanged(id.to_owned(), s)),
            )
        };

        let row_el = container(
            row![
                checkbox(field.enabled)
                    .on_toggle(move |_| Message::Request(RequestMsg::FormFieldToggled(
                        id.to_owned()
                    )))
                    .size(crate::ui::theme::scaled_px(14.0))
                    .spacing(0)
                    .style(move |_, status| checkbox_style(t, status)),
                type_widget,
                crate::ui::request::cell::text_cell(
                    t.tr("Key", "键"),
                    &field.key,
                    12.0,
                    [4, 6],
                    120,
                    move |s| Message::Request(RequestMsg::FormFieldKeyChanged(id.to_owned(), s)),
                ),
                value_widget,
                preview_actions(tab, field),
                button(
                    icons::close()
                        .size(crate::ui::theme::scaled_px(10.0))
                        .color(Palette::text_muted())
                )
                .on_press(Message::Request(RequestMsg::FormFieldRemoved(
                    id.to_owned()
                )))
                .style(iced::widget::button::text)
                .padding([3, 6]),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center),
        )
        .style(move |_| iced::widget::container::Style {
            background: if i % 2 == 0 {
                Some(Background::Color(Palette::row_odd()))
            } else {
                None
            },
            ..Default::default()
        })
        .padding(iced::Padding {
            top: 2.0,
            right: 8.0,
            bottom: 2.0,
            left: 8.0,
        })
        .width(Length::Fill);
        col = col.push(row_el);
        if let Some(expanded) = form_value_viewer(tab, field) {
            col = col.push(expanded);
        }
    }
    col = col.push(
        container(
            button(
                row![
                    text("+")
                        .size(crate::ui::theme::scaled_px(13.0))
                        .color(Palette::accent()),
                    text(t.tr(" Add field", "添加字段"))
                        .size(crate::ui::theme::scaled_px(11.0))
                        .color(Palette::text_muted()),
                ]
                .spacing(4)
                .align_y(iced::Alignment::Center),
            )
            .on_press(Message::Request(RequestMsg::FormFieldAdded))
            .style(iced::widget::button::text)
            .padding([6, 14]),
        )
        .width(Length::Fill),
    );
    crate::ui::components::scroll::vertical(t, col)
        .height(Length::Fill)
        .into()
}
