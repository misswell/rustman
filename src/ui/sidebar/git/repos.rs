use iced::widget::{Space, column, container, hover, row, text, text_input};
use iced::{Alignment, Background, Element, Length, Padding};

use crate::app::AppState;
use crate::message::{GitMsg, Message, RepoHealth};
use crate::services::repos::LOCAL_ID;
use crate::ui::components::button::{Size, Variant, button, button_with_icon};
use crate::ui::components::icon_button::{IconSize, icon_button};
use crate::ui::components::{field, status_dot, tooltip};
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_SM, ICON_SM, MONO, SPACE_LG, SPACE_MD, SPACE_XS, Tokens, row_height, text_caption,
    text_md, text_sm,
};
use crate::ui::tree_label::{Face, baseline_shift, on_baseline};
use crate::ui::widgets::shortcut_guard::guard_input;

use super::section;

const BRANCHES_SHOWN: usize = 20;

pub fn branches<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    if state.git_branches.is_empty() {
        return Space::new().into();
    }
    let idle = !state.git.jobs.is_busy();
    let mut list = column![section(t, t.tr("Branches", "分支"), None, None)];
    for branch in state.git_branches.iter().take(BRANCHES_SHOWN) {
        let mark: Element<'a, Message> = if branch.is_head {
            icons::check().size(ICON_SM).color(t.accent_text).into()
        } else {
            Space::new().width(ICON_SM).into()
        };
        let content = row![
            container(mark).width(CONTROL_SM),
            text(branch.name.as_str())
                .size(text_sm())
                .font(MONO)
                .color(if branch.is_head { t.text } else { t.text_muted }),
        ]
        .align_y(Alignment::Center);
        let switch = (idle && !branch.is_head)
            .then(|| Message::Git(GitMsg::SwitchBranch(branch.name.clone())));
        list = list.push(selectable_row(t, content, switch));
    }
    let name = guard_input(
        text_input(t.tr("New branch", "新建分支"), &state.git_new_branch)
            .on_input(|v| Message::Git(GitMsg::NewBranchNameChanged(v)))
            .on_submit_maybe(idle.then_some(Message::Git(GitMsg::CreateBranch)))
            .size(text_sm())
            .padding([SPACE_XS, SPACE_MD])
            .style(move |_, s| field::field(t, s)),
    );
    let create = icon_button(t, icons::plus(), IconSize::Small)
        .on_press_maybe(idle.then_some(Message::Git(GitMsg::CreateBranch)));
    list.push(
        container(
            row![
                name,
                tooltip::tooltip(t, create, t.tr("Create branch", "创建分支"), None)
            ]
            .spacing(SPACE_XS)
            .align_y(Alignment::Center),
        )
        .padding([SPACE_XS, SPACE_LG]),
    )
    .into()
}

pub fn repositories<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let idle = !state.git.jobs.is_busy();
    let mut list = column![section(
        t,
        t.tr("Repositories", "仓库"),
        Some(state.git_repos.len()),
        None
    )];
    for repo in &state.git_repos {
        let active = repo.id == state.git_active_repo;
        let summary = state.git_repo_summaries.iter().find(|s| s.id == repo.id);
        let dot = if active { t.accent } else { t.border_strong };
        let mut content = row![
            container(status_dot::dot(dot))
                .width(CONTROL_SM)
                .center_x(CONTROL_SM),
            text(repo.name.as_str())
                .size(text_md())
                .color(t.text)
                .width(Length::Fill),
        ]
        .spacing(0)
        .align_y(Alignment::Center);
        match summary.map(|s| &s.health) {
            Some(RepoHealth::Ready { branch, changes }) => {
                if *changes > 0 {
                    content = content.push(on_baseline(
                        text(changes.to_string())
                            .size(text_caption())
                            .color(t.status.warning),
                        baseline_shift(text_md(), Face::Regular, text_caption(), Face::Regular),
                    ));
                }
                content = content.push(on_baseline(
                    text(branch.as_str())
                        .size(text_caption())
                        .font(MONO)
                        .color(t.text_subtle),
                    baseline_shift(text_md(), Face::Regular, text_caption(), Face::Mono),
                ));
            }
            Some(RepoHealth::Missing) => {
                content = content.push(on_baseline(
                    text(t.tr("Folder missing", "文件夹不存在"))
                        .size(text_caption())
                        .color(t.status.error),
                    baseline_shift(text_md(), Face::Regular, text_caption(), Face::Regular),
                ))
            }
            Some(RepoHealth::NotARepository) => {
                content = content.push(on_baseline(
                    text(t.tr("Not a repo", "不是仓库"))
                        .size(text_caption())
                        .color(t.status.error),
                    baseline_shift(text_md(), Face::Regular, text_caption(), Face::Regular),
                ))
            }
            Some(RepoHealth::Failed(_)) => {
                content = content.push(on_baseline(
                    text(t.tr("Unreadable", "无法读取"))
                        .size(text_caption())
                        .color(t.status.error),
                    baseline_shift(text_md(), Face::Regular, text_caption(), Face::Regular),
                ))
            }
            None => {}
        }
        let row_el = selectable_row(
            t,
            content.spacing(SPACE_MD),
            Some(Message::Git(GitMsg::SelectRepo(repo.id.clone()))),
        );
        if repo.id == LOCAL_ID {
            list = list.push(row_el);
        } else {
            let remove = icon_button(t, icons::close(), IconSize::Small)
                .on_press_maybe(idle.then(|| Message::Git(GitMsg::RemoveRepo(repo.id.clone()))));
            let actions = container(tooltip::tooltip(
                t,
                remove,
                t.tr("Remove from RustmanX", "从 RustmanX 移除"),
                None,
            ))
            .width(Length::Fill)
            .height(row_height())
            .align_x(Alignment::End)
            .align_y(Alignment::Center)
            .padding(Padding {
                right: SPACE_XS,
                ..Padding::ZERO
            });
            list = list.push(hover(row_el, actions));
        }
    }
    let url = guard_input(
        text_input(t.tr("Clone from URL", "从 URL 克隆"), &state.git_clone_url)
            .on_input(|v| Message::Git(GitMsg::CloneUrlChanged(v)))
            .on_submit_maybe(idle.then_some(Message::Git(GitMsg::CloneRepo)))
            .size(text_sm())
            .padding([SPACE_XS, SPACE_MD])
            .style(move |_, s| field::field(t, s)),
    );
    let clone = button(t, t.tr("Clone", "克隆"), Variant::Secondary, Size::Compact)
        .on_press_maybe(idle.then_some(Message::Git(GitMsg::CloneRepo)));
    let open = button_with_icon(
        t,
        icons::folder(),
        t.tr("Open folder…", "打开文件夹…"),
        Variant::Ghost,
        Size::Compact,
    )
    .on_press_maybe(idle.then_some(Message::Git(GitMsg::OpenFolder)));
    list.push(
        container(
            column![
                row![url, clone]
                    .spacing(SPACE_XS)
                    .align_y(Alignment::Center),
                open
            ]
            .spacing(SPACE_XS),
        )
        .padding([SPACE_XS, SPACE_LG]),
    )
    .into()
}

/// A full-width 28 px row that runs `on_press`, if any, when clicked.
fn selectable_row<'a>(
    t: &'static Tokens,
    content: impl Into<Element<'a, Message>>,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    iced::widget::button(container(content).center_y(Length::Fill))
        .on_press_maybe(on_press)
        .width(Length::Fill)
        .height(row_height())
        .padding(Padding {
            left: SPACE_MD,
            right: SPACE_LG,
            ..Padding::ZERO
        })
        .style(move |_, status| {
            use iced::widget::button::Status;
            iced::widget::button::Style {
                background: matches!(status, Status::Hovered | Status::Pressed)
                    .then_some(Background::Color(t.hover)),
                text_color: t.text,
                ..Default::default()
            }
        })
        .into()
}
