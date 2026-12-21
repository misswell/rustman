use iced::widget::Text;

use crate::message::{
    AppMsg, ImportMsg, LayoutMsg, Message, RequestMsg, SettingsMsg, SidebarMsg, SidebarPanel,
};
use crate::ui::components::tooltip::shortcut;
use crate::ui::icons;

/// One action the palette can run.
pub struct Command {
    pub label: &'static str,
    pub chinese_label: &'static str,
    /// The key that goes with the platform modifier ("T" for Ctrl T).
    pub key: Option<&'static str>,
    pub icon: fn() -> Text<'static>,
    pub action: fn() -> Message,
    /// Listed before anything is typed.
    pub suggested: bool,
}

impl Command {
    pub fn shortcut(&self) -> Option<String> {
        self.key.map(shortcut)
    }
}

const fn command(
    label: &'static str,
    chinese_label: &'static str,
    key: Option<&'static str>,
    icon: fn() -> Text<'static>,
    action: fn() -> Message,
) -> Command {
    Command {
        label,
        chinese_label,
        key,
        icon,
        action,
        suggested: false,
    }
}

const fn suggested(command: Command) -> Command {
    Command {
        suggested: true,
        ..command
    }
}

pub static COMMANDS: [Command; 23] = [
    suggested(command(
        "New Tab",
        "新建标签页",
        Some("T"),
        icons::plus,
        || Message::Request(RequestMsg::NewTab),
    )),
    command(
        "Send Request",
        "发送请求",
        Some("Enter"),
        icons::send,
        || Message::Request(RequestMsg::Send),
    ),
    command(
        "Save Request",
        "保存请求",
        Some("S"),
        icons::check,
        || Message::Request(RequestMsg::SaveRequest),
    ),
    command(
        "Close Tab",
        "关闭标签页",
        Some("W"),
        icons::close,
        || Message::Request(RequestMsg::CloseCurrentTab),
    ),
    command(
        "Focus URL Bar",
        "聚焦地址栏",
        Some("L"),
        icons::globe,
        || Message::App(AppMsg::FocusUrlBar),
    ),
    command(
        "Export Request as cURL",
        "将请求导出为 cURL",
        Some("E"),
        icons::curl,
        || Message::Request(RequestMsg::ExportCurl),
    ),
    command(
        "Import cURL / HTTPie Command",
        "导入 cURL / HTTPie 命令",
        None,
        icons::import,
        || Message::Request(RequestMsg::OpenImportDialog),
    ),
    suggested(command(
        "Import cURL From Clipboard",
        "从剪贴板导入 cURL",
        Some("I"),
        icons::clipboard_paste,
        || Message::Request(RequestMsg::ImportFromClipboard),
    )),
    command(
        "Import Collection From File",
        "从文件导入集合",
        None,
        icons::file_input,
        || Message::Import(ImportMsg::ImportCollectionFile),
    ),
    command(
        "Import Bruno Folder",
        "导入 Bruno 文件夹",
        None,
        icons::folder,
        || Message::Import(ImportMsg::ImportCollectionFolder),
    ),
    command(
        "Export All Collections",
        "导出所有集合",
        None,
        icons::export,
        || Message::Import(ImportMsg::ExportAllCollections),
    ),
    command(
        "New Collection",
        "新建集合",
        None,
        icons::folder_plus,
        || Message::Sidebar(SidebarMsg::NewCollection),
    ),
    command(
        "New Environment",
        "新建环境",
        None,
        icons::environments,
        || Message::Sidebar(SidebarMsg::EnvironmentCreated),
    ),
    command(
        "Show Collections",
        "显示集合",
        None,
        icons::collections,
        || Message::Sidebar(SidebarMsg::PanelSelected(SidebarPanel::Collections)),
    ),
    command(
        "Show History",
        "显示历史记录",
        None,
        icons::history,
        || Message::Sidebar(SidebarMsg::PanelSelected(SidebarPanel::History)),
    ),
    command(
        "Show Environments",
        "显示环境",
        None,
        icons::environments,
        || Message::Sidebar(SidebarMsg::PanelSelected(SidebarPanel::Environments)),
    ),
    command(
        "Show Source Control",
        "显示源代码管理",
        None,
        icons::git_branch,
        || Message::Sidebar(SidebarMsg::PanelSelected(SidebarPanel::Git)),
    ),
    command(
        "Open Settings",
        "打开设置",
        None,
        icons::settings,
        || {
            Message::Settings(SettingsMsg::PageSelected(
                crate::ui::settings::Page::General,
            ))
        },
    ),
    command(
        "Toggle Sidebar",
        "切换侧栏",
        None,
        icons::arrow_left,
        || Message::Sidebar(SidebarMsg::ToggleCollapsed),
    ),
    command(
        "Toggle Split Direction",
        "切换分栏方向",
        None,
        icons::braces,
        || Message::Settings(SettingsMsg::LayoutDirectionToggled),
    ),
    command("Zoom In", "放大", Some("="), icons::plus, || {
        Message::Layout(LayoutMsg::ZoomIn)
    }),
    command("Zoom Out", "缩小", Some("-"), icons::arrow_down, || {
        Message::Layout(LayoutMsg::ZoomOut)
    }),
    command(
        "Reset Zoom",
        "重置缩放",
        Some("0"),
        icons::refresh,
        || Message::Layout(LayoutMsg::ZoomReset),
    ),
];

#[cfg(test)]
mod tests {
    use super::COMMANDS;

    /// Distinct, Title Case labels: duplicates would be two identical rows,
    /// and the list is matched by substring.
    #[test]
    fn command_labels_are_unique_and_title_case() {
        let mut labels: Vec<&str> = COMMANDS.iter().map(|c| c.label).collect();
        for label in &labels {
            for word in label.split([' ', '-']) {
                let Some(first) = word.chars().next() else {
                    continue;
                };
                let brand = word.chars().skip(1).any(char::is_uppercase);
                assert!(
                    !first.is_alphabetic() || first.is_uppercase() || brand || word == "as",
                    "{label:?} is not Title Case"
                );
            }
        }
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), COMMANDS.len(), "duplicate command label");
    }
}
