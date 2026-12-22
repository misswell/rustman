use std::sync::LazyLock;

use iced::widget::{column, container, row, text};
use iced::{Alignment, Element, Length};

use crate::message::Message;
use crate::ui::components::Surface;
use crate::ui::components::kbd::{KeyCap, kbd};
use crate::ui::components::tooltip::shortcut;
use crate::ui::theme::{CONTROL_LG, Tokens, text_md};

use super::rule;

/// What each shortcut does, its keys, and whether they take the platform modifier.
const SHORTCUTS: [(&str, &str, &str, bool); 13] = [
    ("Send request", "发送请求", "Enter", true),
    ("New tab", "新建标签页", "T", true),
    ("Close tab", "关闭标签页", "W", true),
    ("Save request", "保存请求", "S", true),
    ("Search or run a command", "搜索或运行命令", "K", true),
    ("Focus the URL", "聚焦网址", "L", true),
    ("Find in the response", "在响应中查找", "F", true),
    ("Copy as cURL", "复制为 cURL", "E", true),
    (
        "Import cURL from the clipboard",
        "从剪贴板导入 cURL",
        "I",
        true,
    ),
    ("Next tab", "下一个标签页", "Tab", true),
    ("Switch to tab 1–9", "切换到标签页 1–9", "Alt 1–9", false),
    ("Zoom in, out, reset", "放大、缩小、重置", "= − 0", true),
    ("Close a dialog or menu", "关闭对话框或菜单", "Esc", false),
];

/// The key labels, with the platform modifier where it applies.
static KEYS: LazyLock<Vec<String>> = LazyLock::new(|| {
    SHORTCUTS
        .iter()
        .map(|&(_, _, keys, with_modifier)| {
            if with_modifier {
                shortcut(keys)
            } else {
                keys.to_owned()
            }
        })
        .collect()
});

pub fn view<'a>(t: &'static Tokens) -> Element<'a, Message> {
    let mut list = column![];
    for (i, ((action, chinese, ..), keys)) in SHORTCUTS.iter().zip(KEYS.iter()).enumerate() {
        if i > 0 {
            list = list.push(rule(t));
        }
        list = list.push(
            container(
                row![
                    text(t.tr(action, chinese))
                        .size(text_md())
                        .color(t.text)
                        .width(Length::Fill),
                    kbd(t, KeyCap::Text(keys), Surface::Raised),
                ]
                .align_y(Alignment::Center),
            )
            .height(CONTROL_LG)
            .align_y(Alignment::Center),
        );
    }
    list.into()
}
