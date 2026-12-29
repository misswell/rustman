//! The app's dialogs on one raised shell: title row, body, right-aligned
//! footer. Esc and a click on the scrim dismiss them.

use iced::widget::{Space, Text, column, container, row, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::app::AppState;
use crate::message::{ClashChoice, GitMsg, ImportMsg, Message, RequestMsg, SidebarMsg, UrlMsg};
use crate::state::sidebar::Clash;
use crate::ui::components::Surface;
use crate::ui::components::button::{Size, Variant, button_on, button_with_icon};
use crate::ui::components::icon_button::{IconSize, icon_button};
use crate::ui::components::kbd::{KeyCap, kbd};
use crate::ui::components::menu::panel_style;
use crate::ui::components::{scroll, tooltip};
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_LG, HAIRLINE, ICON_MD, MONO, RADIUS_SM, SPACE_2XL, SPACE_LG, SPACE_MD, SPACE_XL,
    SPACE_XS, Tokens, UI_FONT_MEDIUM, line, line_lg, line_md, line_sm, text_md, text_sm, text_xl,
};
use crate::ui::widgets::shortcut_guard::guard_input;

mod locations;
pub(super) mod postman;
mod source;

pub(super) use locations::{folder_dialog, save_dialog};
pub(super) use source::refresh_dialog;

const NARROW: f32 = 420.0;
const MEDIUM: f32 = 480.0;
const WIDE: f32 = 560.0;
const COMMAND_HEIGHT: f32 = 200.0;
const OPTION_ROW: f32 = 52.0;
/// The free height above and below a dialog, 11 to 17: the mockup's Save
/// dialog sits 176 px down a 900 px window.
const ABOVE: u16 = 11;
const BELOW: u16 = 17;

/// The shared dialog shell.
struct Dialog<'a> {
    width: f32,
    title: Element<'a, Message>,
    subtitle: Option<Element<'a, Message>>,
    body: Element<'a, Message>,
    footer: Vec<Element<'a, Message>>,
    dismiss: Message,
}

impl<'a> Dialog<'a> {
    fn view(self, t: &'a Tokens) -> Element<'a, Message> {
        let close = icon_button(t, icons::close(), IconSize::Medium).on_press(self.dismiss.clone());
        let mut head = column![
            row![
                self.title,
                Space::new().width(Length::Fill),
                tooltip::tooltip(t, close, t.tr("Close", "关闭"), Some("Esc".to_owned()))
            ]
            .align_y(Alignment::Center)
        ];
        if let Some(subtitle) = self.subtitle {
            head = head.push(subtitle);
        }
        let mut content = column![head, Space::new().height(SPACE_XL), self.body];
        if !self.footer.is_empty() {
            content = content.push(Space::new().height(SPACE_2XL)).push(
                row![Space::new().width(Length::Fill)]
                    .extend(self.footer)
                    .spacing(SPACE_MD)
                    .align_y(Alignment::Center),
            );
        }
        let card = container(content)
            .width(self.width)
            .padding(Padding {
                top: SPACE_XL + SPACE_XS + HAIRLINE,
                right: SPACE_2XL + HAIRLINE,
                bottom: SPACE_2XL + HAIRLINE,
                left: SPACE_2XL + HAIRLINE,
            })
            .style(move |_| panel_style(t));
        crate::ui::widgets::overlay::modal_layer(card, self.dismiss, move |card| {
            container(column![
                Space::new().height(Length::FillPortion(ABOVE)),
                row![
                    Space::new().width(Length::Fill),
                    card,
                    Space::new().width(Length::Fill)
                ],
                Space::new().height(Length::FillPortion(BELOW)),
            ])
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(t.scrim)),
                ..Default::default()
            })
            .into()
        })
    }
}

fn title<'a>(t: &'a Tokens, s: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    text(s)
        .size(text_xl())
        .line_height(line(line_lg()))
        .font(UI_FONT_MEDIUM)
        .color(t.text)
        .into()
}

fn paragraph<'a>(t: &'a Tokens, s: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    text(s)
        .size(text_md())
        .line_height(line(line_md()))
        .color(t.on_raised.text_muted)
        .into()
}

fn label<'a>(t: &'a Tokens, s: &'static str) -> Element<'a, Message> {
    container(
        text(s)
            .size(text_sm())
            .font(UI_FONT_MEDIUM)
            .color(t.on_raised.text_muted),
    )
    .padding(Padding {
        bottom: SPACE_XS + 2.0,
        ..Padding::ZERO
    })
    .into()
}

/// A line of small text under a field: a hint, or what went wrong.
fn note<'a>(s: impl text::IntoFragment<'a>, color: Color) -> Element<'a, Message> {
    container(
        text(s)
            .size(text_sm())
            .line_height(line(line_sm()))
            .color(color),
    )
    .padding(Padding {
        top: SPACE_XS + 2.0,
        ..Padding::ZERO
    })
    .into()
}

fn cancel<'a>(t: &'a Tokens, label: &'static str, message: Message) -> Element<'a, Message> {
    button_on(t, Surface::Raised, label, Variant::Secondary, Size::Large)
        .on_press(message)
        .into()
}

/// The primary action; disabled while `message` is `None`.
fn confirm<'a>(
    t: &'a Tokens,
    label: &'static str,
    message: impl Into<Option<Message>>,
) -> Element<'a, Message> {
    button_on(t, Surface::Raised, label, Variant::Primary, Size::Large)
        .on_press_maybe(message.into())
        .into()
}

/// The confirming action of a destructive dialog.
fn danger<'a>(t: &'a Tokens, label: &'static str, message: Message) -> Element<'a, Message> {
    button_on(t, Surface::Raised, label, Variant::Danger, Size::Large)
        .on_press(message)
        .into()
}

fn panel<'a>(
    t: &'a Tokens,
    content: impl Into<Element<'a, Message>>,
) -> container::Container<'a, Message> {
    container(content)
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(t.surface)),
            border: Border {
                color: t.on_raised.border,
                width: HAIRLINE,
                radius: RADIUS_SM.into(),
            },
            ..Default::default()
        })
}

pub(super) fn custom_method<'a>(t: &'a Tokens, draft: &'a str) -> Element<'a, Message> {
    let dismiss = Message::Request(RequestMsg::CustomMethodDismissed);
    let apply = draft
        .parse()
        .ok()
        .map(|m| Message::Request(RequestMsg::MethodChanged(m)));
    let mut field = locations::name_field(t, "PROPFIND", draft)
        .id("custom-http-method")
        .font(MONO)
        .on_input(|s| Message::Request(RequestMsg::CustomMethodEdited(s)));
    if let Some(message) = &apply {
        field = field.on_submit(message.clone());
    }
    let hint = if apply.is_none() && !draft.is_empty() {
        note(
            t.tr(
                "Invalid HTTP method. Use one ASCII token without spaces.",
                "方法名无效，请使用不含空格的 ASCII 标记。",
            ),
            t.on_raised.status.error,
        )
    } else {
        note(
            t.tr(
                "Custom methods are case-sensitive.",
                "自定义方法区分大小写。",
            ),
            t.on_raised.text_muted,
        )
    };
    Dialog {
        width: NARROW,
        title: title(t, t.tr("Custom HTTP method", "自定义 HTTP 方法")),
        subtitle: None,
        body: column![guard_input(field), hint].into(),
        footer: vec![
            cancel(t, t.tr("Cancel", "取消"), dismiss.clone()),
            confirm(t, t.tr("Apply", "应用"), apply),
        ],
        dismiss,
    }
    .view(t)
}

pub(super) fn export_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let id = state.export_dialog_collection.clone().unwrap_or_default();
    let name = state
        .collections
        .iter()
        .find(|c| c.id == id)
        .map_or("", |c| c.name.as_str());
    let body = column![
        option(
            t,
            icons::export(),
            "Postman collection v2.1",
            t.tr("For Postman and compatible tools", "适用于 Postman 和兼容工具"),
            None,
            Message::Import(ImportMsg::ExportCollection(id.clone())),
        ),
        option(
            t,
            icons::braces(),
            "Rustman JSON",
            t.tr("Lossless; imports back into Rustman", "无损格式，可重新导入 Rustman"),
            None,
            Message::Import(ImportMsg::ExportCollectionJson(id)),
        ),
        Space::new().height(SPACE_XL),
        crate::ui::settings::setting_row(
            t,
            t.tr("Include secrets", "包含敏感信息"),
            t.tr("Also exports credentials and original Postman metadata, which may contain secrets in scripts and examples.", "同时导出凭据和原始 Postman 元数据。脚本和响应示例可能含有敏感信息。"),
            crate::ui::settings::switch(
                t,
                state.sidebar.export_include_secrets,
                Message::Import(ImportMsg::ExportIncludeSecretsToggled),
            ),
        ),
    ];
    Dialog {
        width: MEDIUM,
        title: title(
            t,
            t.tr("Export “{name}”", "导出“{name}”")
                .replace("{name}", name),
        ),
        subtitle: Some(paragraph(t, t.tr("Choose a format.", "选择格式。"))),
        body: body.into(),
        footer: vec![cancel(
            t,
            t.tr("Cancel", "取消"),
            Message::Import(ImportMsg::CloseExportDialog),
        )],
        dismiss: Message::Import(ImportMsg::CloseExportDialog),
    }
    .view(t)
}

pub(super) fn migration<'a>(
    t: &'a Tokens,
    dialog: &'a crate::message::MigrationDialog,
) -> Element<'a, Message> {
    use crate::message::MigrationDialog;
    let dismiss = Message::Import(ImportMsg::CloseReview);
    let mut footer = vec![cancel(t, t.tr("Close", "关闭"), dismiss.clone())];
    let mut content = column![].spacing(SPACE_MD);
    let heading = match dialog {
        MigrationDialog::Preview(data) => {
            let (outcome, report) = data.as_ref();
            content = content.push(paragraph(
                t,
                format!(
                    "{} {} · {} {} · {} {} · {} {}",
                    report.collections.len(),
                    t.tr("collections", "个集合"),
                    report.groups,
                    t.tr("folders", "个分组"),
                    report.requests,
                    t.tr("requests", "条请求"),
                    report.environments,
                    t.tr("environments", "个环境")
                ),
            ));
            for c in &outcome.collections {
                content = content.push(
                    text(c.collection.name.as_str())
                        .size(text_md())
                        .font(UI_FONT_MEDIUM)
                        .color(t.text),
                );
                for g in c.all_groups().into_iter().take(50) {
                    content = content.push(paragraph(
                        t,
                        format!(
                            "  {} · {} {}",
                            g.name,
                            g.requests.len(),
                            t.tr("direct requests", "条直属请求")
                        ),
                    ));
                }
                if c.all_groups().len() > 50 {
                    content = content.push(paragraph(
                        t,
                        t.tr("Showing the first 50 folders", "仅显示前 50 个分组"),
                    ));
                }
            }
            content = content.push(paragraph(
                t,
                format!(
                    "{} {} · {} {} · {} {}",
                    report.duplicates,
                    t.tr("duplicates", "条重复请求"),
                    report.name_conflicts,
                    t.tr("name conflicts", "个同名集合"),
                    report.files_to_attach,
                    t.tr("files to attach", "个文件需重新选择")
                ),
            ));
            for warning in report.warnings.iter().take(50) {
                content = content.push(paragraph(t, warning.as_str()));
            }
            if report.warnings.len() > 50 {
                content = content.push(paragraph(
                    t,
                    format!(
                        "{} {}",
                        report.warnings.len() - 50,
                        t.tr("more warnings", "条其他提示")
                    ),
                ));
            }
            if report.id_conflicts {
                content = content.push(paragraph(
                    t,
                    t.tr(
                        "ID conflict. Review replace or copy next. This path has no batch undo.",
                        "ID 冲突。下一步请选择替换或复制。此操作不支持批次回滚。",
                    ),
                ));
                footer.push(confirm(
                    t,
                    t.tr("Review conflict", "处理冲突"),
                    Message::Import(ImportMsg::CommitImport(false)),
                ));
            } else if report.duplicates > 0 {
                footer.push(cancel(
                    t,
                    t.tr("Import all", "全部导入"),
                    Message::Import(ImportMsg::CommitImport(false)),
                ));
                footer.push(confirm(
                    t,
                    t.tr("Skip duplicates", "跳过重复项"),
                    Message::Import(ImportMsg::CommitImport(true)),
                ));
            } else {
                footer.push(confirm(
                    t,
                    t.tr("Import", "导入"),
                    (!outcome.collections.is_empty() || !outcome.environments.is_empty())
                        .then_some(Message::Import(ImportMsg::CommitImport(false))),
                ));
            }
            t.tr("Import preview", "导入预览")
        }
        MigrationDialog::History(batches) => {
            if batches.is_empty() {
                content = content.push(paragraph(t, t.tr("No recorded imports", "还没有导入记录")));
            }
            for batch in batches {
                let time = chrono::DateTime::from_timestamp_millis(batch.created_at)
                    .map(|d| {
                        d.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                            .to_string()
                    })
                    .unwrap_or_default();
                let action = if batch.modified {
                    paragraph(t, t.tr("Modified · protected", "已修改，禁止回滚"))
                } else {
                    cancel(
                        t,
                        t.tr("Review undo", "查看回滚"),
                        Message::Import(ImportMsg::ConfirmUndo(batch.id.clone())),
                    )
                };
                content = content.push(
                    row![
                        column![
                            paragraph(
                                t,
                                format!(
                                    "{time} · {} {}",
                                    batch.requests,
                                    t.tr("requests", "条请求")
                                )
                            ),
                            text(batch.id.as_str()).size(text_sm())
                        ]
                        .width(Length::Fill),
                        action
                    ]
                    .align_y(Alignment::Center),
                );
            }
            t.tr("Import history", "导入历史")
        }
        MigrationDialog::Confirm(b) => {
            content = content.push(paragraph(t, b.id.as_str())).push(paragraph(
                t,
                format!(
                    "{} {} {} · {} {} · {} {} · {} {}",
                    t.tr("Permanently remove", "将永久删除"),
                    b.collections,
                    t.tr("collections", "个集合"),
                    b.groups,
                    t.tr("folders", "个分组"),
                    b.requests,
                    t.tr("requests", "条请求"),
                    b.environments,
                    t.tr("environments", "个环境")
                ),
            ));
            footer.push(danger(
                t,
                t.tr("Undo import", "确认回滚"),
                Message::Import(ImportMsg::UndoBatch),
            ));
            t.tr("Undo this import?", "回滚本次导入？")
        }
    };
    Dialog {
        width: WIDE,
        title: title(t, heading),
        subtitle: None,
        body: container(iced::widget::scrollable(content).height(Length::Shrink))
            .max_height(320)
            .into(),
        footer,
        dismiss,
    }
    .view(t)
}

pub(super) fn postman_import_report<'a>(
    t: &'a Tokens,
    (summary, warnings): &'a (String, Vec<String>),
) -> Element<'a, Message> {
    let dismiss = Message::Import(ImportMsg::ClosePostmanReport);
    let warnings = column(
        warnings
            .iter()
            .map(|warning| paragraph(t, warning.as_str())),
    )
    .spacing(SPACE_MD);
    Dialog {
        width: WIDE,
        title: title(t, t.tr("Postman import report", "Postman 导入报告")),
        subtitle: Some(paragraph(t, summary.as_str())),
        body: container(iced::widget::scrollable(warnings).height(Length::Shrink))
            .max_height(240)
            .into(),
        footer: vec![cancel(t, t.tr("Close", "关闭"), dismiss.clone())],
        dismiss,
    }
    .view(t)
}

/// One choice in a dialog: an icon tile, a title and a line of detail.
fn option<'a>(
    t: &'a Tokens,
    icon: Text<'a>,
    title: &'static str,
    detail: &'static str,
    keys: Option<&'a str>,
    on_press: Message,
) -> Element<'a, Message> {
    let tile = container(icon.size(ICON_MD).color(t.accent_text))
        .center_x(CONTROL_LG)
        .center_y(CONTROL_LG)
        .style(move |_| container::Style {
            background: Some(Background::Color(t.surface)),
            border: Border {
                color: t.on_raised.border,
                width: HAIRLINE,
                radius: RADIUS_SM.into(),
            },
            ..Default::default()
        });
    let mut content = row![
        tile,
        column![
            text(title)
                .size(text_md())
                .font(UI_FONT_MEDIUM)
                .color(t.text),
            text(detail).size(text_sm()).color(t.on_raised.text_muted),
        ]
        .width(Length::Fill),
    ]
    .spacing(SPACE_LG)
    .align_y(Alignment::Center);
    if let Some(keys) = keys {
        content = content.push(kbd(t, KeyCap::Text(keys), Surface::Raised));
    }
    iced::widget::button(container(content).center_y(Length::Fill))
        .on_press(on_press)
        .width(Length::Fill)
        .height(OPTION_ROW)
        .padding([0.0, SPACE_MD])
        .style(move |_, status| {
            use iced::widget::button::Status;
            iced::widget::button::Style {
                background: matches!(status, Status::Hovered | Status::Pressed)
                    .then_some(Background::Color(t.on_raised.hover)),
                text_color: t.text,
                border: Border {
                    radius: RADIUS_SM.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
        .into()
}

pub(super) fn close_confirm_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    if let Some(batch) = &state.chrome.batch
        && batch.discard_count > 0
    {
        let count = batch.discard_count;
        return Dialog {
            width: NARROW,
            title: title(t, t.tr("Force close tabs?", "确认强制关闭标签？")),
            subtitle: None,
            body: paragraph(
                t,
                format!(
                    "{count} {}",
                    t.tr(
                        "tabs have unsaved changes. These edits will be lost.",
                        "个标签有未保存的更改。强制关闭会丢弃这些更改。"
                    )
                ),
            ),
            footer: vec![
                cancel(
                    t,
                    t.tr("Cancel", "取消"),
                    Message::Request(RequestMsg::CancelCloseTab),
                ),
                danger(
                    t,
                    t.tr("Discard and close", "丢弃并关闭"),
                    Message::Request(RequestMsg::ConfirmCloseTab),
                ),
            ],
            dismiss: Message::Request(RequestMsg::CancelCloseTab),
        }
        .view(t);
    }
    let name = state
        .close_confirm_tab
        .as_ref()
        .and_then(|id| state.tabs.get(id))
        .map(|tab| rustman_core::text::head_capped(tab.display_name(), 96))
        .unwrap_or_default();
    Dialog {
        width: NARROW,
        title: title(t, t.tr("Discard unsaved changes?", "丢弃未保存的更改？")),
        subtitle: Some(paragraph(t, name)),
        body: paragraph(
            t,
            t.tr(
                "This tab has edits that haven't been saved. Save them, or close it and lose them.",
                "此标签页有未保存的更改。可以保存后再关闭，或直接关闭并丢弃这些更改。",
            ),
        ),
        footer: vec![
            cancel(
                t,
                t.tr("Cancel", "取消"),
                Message::Request(RequestMsg::CancelCloseTab),
            ),
            cancel(
                t,
                t.tr("Save changes", "保存更改"),
                Message::Request(RequestMsg::SaveAndCloseTab),
            ),
            danger(
                t,
                t.tr("Discard changes", "丢弃更改"),
                Message::Request(RequestMsg::ConfirmCloseTab),
            ),
        ],
        dismiss: Message::Request(RequestMsg::CancelCloseTab),
    }
    .view(t)
}

pub(super) fn delete_confirm_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let Some(pending) = &state.sidebar.confirm_delete else {
        return Space::new().into();
    };
    let side = Message::Sidebar;
    Dialog {
        width: NARROW,
        title: title(t, pending.question(state.language)),
        subtitle: None,
        body: paragraph(t, t.tr("This can't be undone.", "此操作无法撤销。")),
        footer: vec![
            cancel(t, t.tr("Cancel", "取消"), side(SidebarMsg::DeleteCancelled)),
            danger(t, t.tr("Delete", "删除"), side(SidebarMsg::DeleteConfirmed)),
        ],
        dismiss: side(SidebarMsg::DeleteCancelled),
    }
    .view(t)
}

pub(super) fn import_clash_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let Some(pending) = &state.sidebar.import_clash else {
        return Space::new().into();
    };
    let answer = |choice| Message::Import(ImportMsg::ClashResolved(choice));
    let incoming = &pending.collection.collection.name;
    let copy = button_on(
        t,
        Surface::Raised,
        t.tr("Import as a copy", "作为副本导入"),
        Variant::Secondary,
        Size::Large,
    )
    .on_press(answer(ClashChoice::Copy));
    let (heading, body, mut footer): (String, String, Vec<Element<'_, Message>>) = match &pending.clash {
        Clash::Replaces { name, requests } => (
            t.tr("Replace '{name}'?", "替换“{name}”？").replace("{name}", name),
            t.tr("'{incoming}' is a collection already here, holding {requests} request{suffix}. Replace it, or import a copy with new ids and keep both.", "集合“{incoming}”已存在，包含 {requests} 个请求。替换它，或导入使用新 ID 的副本以保留两者。").replace("{suffix}", if *requests == 1 { "" } else { "s" }).replace("{requests}", &requests.to_string()).replace("{incoming}", incoming),
            vec![copy.into()],
        ),
        Clash::SharesIds => (
            t.tr("Import '{incoming}' as a copy?", "将“{incoming}”作为副本导入？").replace("{incoming}", incoming),
            t.tr("Some of its folders or requests have the same ids as ones in other collections. A copy gets new ids, so nothing here is overwritten.", "其中的部分文件夹或请求与其他集合的 ID 相同。副本将获得新 ID，不会覆盖已有内容。").to_owned(),
            Vec::new(),
        ),
    };
    footer.insert(
        0,
        cancel(t, t.tr("Skip", "跳过"), answer(ClashChoice::Skip)),
    );
    footer.push(match &pending.clash {
        Clash::Replaces { name, .. } => button_on(
            t,
            Surface::Raised,
            t.tr("Replace '{name}'", "替换“{name}”")
                .replace("{name}", name),
            Variant::Primary,
            Size::Large,
        )
        .on_press(answer(ClashChoice::Replace))
        .into(),
        Clash::SharesIds => confirm(
            t,
            t.tr("Import as a copy", "作为副本导入"),
            answer(ClashChoice::Copy),
        ),
    });
    Dialog {
        width: WIDE,
        title: title(t, heading),
        subtitle: None,
        body: paragraph(t, body),
        footer,
        dismiss: answer(ClashChoice::Skip),
    }
    .view(t)
}

pub(super) fn restore_confirm_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let id = state.git_restore_confirm.clone().unwrap_or_default();
    let short: String = id.chars().take(7).collect();
    let heading = row![
        title(t, t.tr("Restore commit ", "恢复提交 ")),
        text(short).size(text_xl()).font(MONO).color(t.accent_text),
        title(t, "?"),
    ]
    .align_y(Alignment::Center);
    Dialog {
        width: NARROW,
        title: heading.into(),
        subtitle: None,
        body: paragraph(
            t,
            t.tr("Your collections go back to this commit. Uncommitted changes, including edits open in tabs, are \
             overwritten, and collections added since are removed.", "集合将恢复到此提交。未提交的更改（包括打开的标签页中的编辑）会被覆盖，此后添加的集合也会被移除。"),
        ),
        footer: vec![
            cancel(t, t.tr("Cancel", "取消"), Message::Git(GitMsg::CancelRestore)),
            danger(t, t.tr("Restore", "恢复"), Message::Git(GitMsg::RestoreCommit(id))),
        ],
        dismiss: Message::Git(GitMsg::CancelRestore),
    }
    .view(t)
}

pub(super) fn curl_modal(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let command = state.curl_modal_command.as_str();
    // A plain text view shapes everything it shows: a huge export gets a
    // capped preview, while Copy still takes the whole command.
    let head = crate::services::format::head_capped(command, crate::consts::EXPORT_PREVIEW_BYTES);
    let mut body = column![];
    if head.len() < command.len() {
        body = body.push(
            text(format!(
                "Showing {} of {}; Copy takes the full command.",
                rustman_core::text::human_size(head.len()),
                rustman_core::text::human_size(command.len()),
            ))
            .size(text_sm())
            .color(t.on_raised.status.warning),
        );
        body = body.push(Space::new().height(SPACE_MD));
    }
    let shown = scroll::both(
        t,
        container(text(head).font(MONO).size(text_sm()).color(t.text))
            .padding([SPACE_MD + 2.0, SPACE_LG]),
    )
    .width(Length::Fill)
    .height(COMMAND_HEIGHT);
    let keep = crate::ui::settings::setting_row(
        t,
        t.tr("Keep {{variables}}", "保留 {{variables}}"),
        t.tr(
            "Share the template without your environment's values.",
            "分享模板时不包含环境变量的值。",
        ),
        crate::ui::settings::switch(
            t,
            state.chrome.curl_keep_variables,
            Message::Request(RequestMsg::CurlKeepVariablesToggled),
        ),
    );
    body = body
        .push(panel(t, shown))
        .push(Space::new().height(SPACE_XL))
        .push(keep);
    let copy = button_with_icon(
        t,
        icons::copy(),
        t.tr("Copy", "复制"),
        Variant::Primary,
        Size::Large,
    )
    .on_press(Message::Request(RequestMsg::CopyCurlToClipboard));
    Dialog {
        width: WIDE,
        title: title(t, t.tr("Copy as cURL", "复制为 cURL")),
        subtitle: None,
        body: body.into(),
        footer: vec![
            cancel(
                t,
                t.tr("Close", "关闭"),
                Message::Request(RequestMsg::CloseCurlModal),
            ),
            copy.into(),
        ],
        dismiss: Message::Request(RequestMsg::CloseCurlModal),
    }
    .view(t)
}

pub(super) fn import_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let close = Message::Request(RequestMsg::CloseImportDialog);
    let mut footer = vec![cancel(t, t.tr("Cancel", "取消"), close.clone())];
    let body: Element<'_, Message> = if state.importing {
        container(paragraph(t, t.tr("Reading the command…", "正在读取命令…")))
            .height(OPTION_ROW)
            .center_y(OPTION_ROW)
            .into()
    } else {
        let form = &state.url_import;
        let fetch = (!form.url.trim().is_empty() && !form.fetching)
            .then(|| Message::Import(ImportMsg::Url(UrlMsg::Submitted)));
        footer.push(cancel(
            t,
            t.tr("Import history", "导入历史"),
            Message::Import(ImportMsg::BatchHistory),
        ));
        footer.push(confirm(t, t.tr("Import URL", "导入 URL"), fetch));
        column![
            option(
                t,
                icons::clipboard_paste(),
                t.tr("Paste from the clipboard", "从剪贴板粘贴"),
                t.tr("A cURL or HTTPie command", "cURL 或 HTTPie 命令"),
                Some(&IMPORT_KEY),
                Message::Request(RequestMsg::ImportFromClipboard),
            ),
            option(
                t,
                icons::curl(),
                t.tr("Choose a command file…", "选择命令文件…"),
                t.tr(
                    "A file holding one cURL or HTTPie command",
                    "包含一条 cURL 或 HTTPie 命令的文件"
                ),
                None,
                Message::Request(RequestMsg::ImportFromFile),
            ),
            option(
                t,
                icons::file_input(),
                t.tr("Import a collection…", "导入集合…"),
                t.tr(
                    "ApiPost, Postman, Bruno, OpenAPI, HTTPie or Rustman",
                    "ApiPost、Postman、Bruno、OpenAPI、HTTPie 或 Rustman"
                ),
                None,
                Message::Import(ImportMsg::ImportCollectionFile),
            ),
            option(
                t,
                icons::folder(),
                t.tr("Import Bruno folder…", "导入 Bruno 文件夹…"),
                t.tr(
                    "A Bruno project directory (.bru or OpenCollection YAML)",
                    "Bruno 项目目录（.bru 或 OpenCollection YAML）"
                ),
                None,
                Message::Import(ImportMsg::ImportCollectionFolder),
            ),
            Space::new().height(SPACE_XL),
            source::url_form(state, t),
        ]
        .into()
    };
    Dialog {
        width: MEDIUM,
        title: title(t, t.tr("Import", "导入")),
        subtitle: Some(paragraph(
            t,
            t.tr(
                "Bring in a request from the command line, or a whole collection from a file, folder or URL.",
                "从命令行导入请求，或从文件、文件夹或 URL 导入整个集合。"
            )
        )),
        body,
        footer,
        dismiss: close,
    }
    .view(t)
}

static IMPORT_KEY: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| crate::ui::components::tooltip::shortcut("I"));
