use iced::Element;

use crate::message::{FolderDialogMsg, ImportMsg, Message, RefreshMsg, RequestMsg, SidebarMsg};
use crate::state::sidebar::{DeleteTarget, RenameTarget};
use crate::ui::components::menu::{self, Entry, Item};
use crate::ui::components::tooltip::shortcut;
use crate::ui::icons;
use crate::ui::theme::{Tokens, UI_FONT};

use super::model::{Row, RowKind};

const ROW_MENU_WIDTH: f32 = 200.0;
const NEW_MENU_WIDTH: f32 = 320.0;

/// The actions of one tree row, shown under its "…" button.
pub fn row_menu(t: &'static Tokens, row: &Row) -> Element<'static, Message> {
    let side = Message::Sidebar;
    let id = row.id.clone();
    let mut entries: Vec<Entry<'static, Message>> = Vec::new();
    let delete = |msg: SidebarMsg| -> Entry<'static, Message> {
        Item::new(t.tr("Delete", "删除"), side(msg))
            .icon(icons::trash())
            .styled(t.on_raised.status.error, UI_FONT)
            .into()
    };
    let add_to_flow = || {
        Item::new(
            t.tr("Add to scenario", "添加到测试场景"),
            Message::Workbench(crate::state::workbench::Action::Automation(
                crate::state::automation::Edit::AddFrom(id.clone()),
            )),
        )
        .icon(icons::play())
        .into()
    };
    match &row.kind {
        RowKind::Collection { .. } | RowKind::Folder { .. } => {
            let parent_is_collection = matches!(row.kind, RowKind::Collection { .. });
            entries.push(new_request(t, id.clone(), parent_is_collection));
            entries.push(new_folder(t, id.clone(), parent_is_collection));
            entries.push(
                Item::new(
                    t.tr("Open in Runner", "在运行器中打开"),
                    Message::Workbench(crate::state::workbench::Action::Run(id.clone())),
                )
                .icon(icons::play())
                .into(),
            );
            entries.push(add_to_flow());
            entries.push(Entry::Separator);
            let target = if parent_is_collection {
                RenameTarget::Collection { id: id.clone() }
            } else {
                RenameTarget::Group { id: id.clone() }
            };
            entries.push(metadata(t, target.clone()));
            entries.push(rename(t, target));
            if let RowKind::Collection {
                refreshable: true, ..
            } = row.kind
            {
                entries.push(refresh(t, id.clone()));
            }
            if parent_is_collection {
                entries.push(
                    Item::new(
                        t.tr("Export…", "导出…"),
                        Message::Import(ImportMsg::OpenExportDialog(id.clone())),
                    )
                    .icon(icons::export())
                    .into(),
                );
            }
            entries.push(Entry::Separator);
            entries.push(delete(SidebarMsg::DeleteAsked(if parent_is_collection {
                DeleteTarget::Collection(id)
            } else {
                DeleteTarget::Folder(id)
            })));
        }
        RowKind::Request { collection_id, .. } => {
            entries.push(
                Item::new(
                    t.tr("Run saved API", "单接口测试"),
                    Message::Workbench(crate::state::workbench::Action::Run(id.clone())),
                )
                .icon(icons::play())
                .into(),
            );
            entries.push(add_to_flow());
            entries.push(
                Item::new(
                    t.tr("Duplicate", "复制"),
                    side(SidebarMsg::CloneRequest {
                        id: id.clone(),
                        collection_id: collection_id.clone(),
                    }),
                )
                .icon(icons::copy())
                .into(),
            );
            entries.push(
                Item::new(
                    t.tr("Copy as cURL", "复制为 cURL"),
                    Message::Request(RequestMsg::CopySavedCurl(collection_id.clone(), id.clone())),
                )
                .icon(icons::curl())
                .into(),
            );
            let target = RenameTarget::Request {
                id: id.clone(),
                collection_id: collection_id.clone(),
            };
            entries.push(metadata(t, target.clone()));
            entries.push(rename(t, target));
            entries.push(Entry::Separator);
            entries.push(delete(SidebarMsg::DeleteRequest {
                id,
                collection_id: collection_id.clone(),
            }));
        }
        RowKind::Empty { .. } => {}
    }
    menu::panel(t, entries, ROW_MENU_WIDTH)
}

/// The sidebar header's "New" menu. "New folder" asks where the folder goes.
pub fn new_menu(t: &'static Tokens) -> Element<'static, Message> {
    let entries = vec![
        Item::new(
            t.tr("New request", "新建请求"),
            Message::Request(RequestMsg::NewTab),
        )
        .icon(icons::file_plus())
        .shortcut(shortcut("T"))
        .into(),
        Item::new(
            t.tr("New collection", "新建集合"),
            Message::Sidebar(SidebarMsg::NewCollection),
        )
        .icon(icons::folder_plus())
        .into(),
        Item::new(
            t.tr("New folder", "新建文件夹"),
            Message::Sidebar(SidebarMsg::FolderDialog(FolderDialogMsg::Opened)),
        )
        .icon(icons::folder())
        .into(),
        Entry::Separator,
        Item::new(
            t.tr(
                "Import cURL / Postman / OpenAPI…",
                "导入 cURL / Postman / OpenAPI…",
            ),
            Message::Request(RequestMsg::OpenImportDialog),
        )
        .icon(icons::import())
        .shortcut(shortcut("I"))
        .into(),
        Item::new(
            t.tr("Import Bruno folder…", "导入 Bruno 文件夹…"),
            Message::Import(ImportMsg::ImportCollectionFolder),
        )
        .icon(icons::folder())
        .into(),
        Item::new(
            t.tr("Export…", "导出…"),
            Message::Import(ImportMsg::ExportAllCollections),
        )
        .icon(icons::export())
        .into(),
    ];
    menu::panel(t, entries, NEW_MENU_WIDTH)
}

fn new_request(
    t: &'static Tokens,
    parent_id: String,
    parent_is_collection: bool,
) -> Entry<'static, Message> {
    Item::new(
        t.tr("New request", "新建请求"),
        Message::Sidebar(SidebarMsg::NewRequestIn {
            parent_id,
            parent_is_collection,
        }),
    )
    .icon(icons::file_plus())
    .into()
}

fn new_folder(
    t: &'static Tokens,
    parent_id: String,
    parent_is_collection: bool,
) -> Entry<'static, Message> {
    Item::new(
        t.tr("New folder", "新建文件夹"),
        Message::Sidebar(SidebarMsg::NewGroupIn {
            parent_id,
            parent_is_collection,
        }),
    )
    .icon(icons::folder())
    .into()
}

/// Fetches the collection's source again; for collections imported from a
/// URL.
pub fn refresh_message(collection_id: String) -> Message {
    Message::Import(ImportMsg::Refresh(RefreshMsg::Asked(collection_id)))
}

fn refresh(t: &'static Tokens, collection_id: String) -> Entry<'static, Message> {
    Item::new(
        t.tr("Refresh from source", "从来源刷新"),
        refresh_message(collection_id),
    )
    .icon(icons::refresh())
    .into()
}

fn metadata(t: &'static Tokens, target: RenameTarget) -> Entry<'static, Message> {
    use crate::state::postman::PostmanMsg;
    Item::new(
        t.tr("Postman metadata…", "Postman 元数据…"),
        Message::Sidebar(SidebarMsg::Postman(PostmanMsg::Open(target))),
    )
    .icon(icons::edit())
    .into()
}

fn rename(t: &'static Tokens, target: RenameTarget) -> Entry<'static, Message> {
    Item::new(
        t.tr("Rename", "重命名"),
        Message::Sidebar(SidebarMsg::RenameStarted(target)),
    )
    .icon(icons::edit())
    .into()
}
