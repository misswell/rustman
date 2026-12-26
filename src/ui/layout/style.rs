use iced::{Background, Border};

use crate::ui::theme::{Palette, RADIUS_SM};

/// The editing surface shared by the request and response panes.
pub fn canvas_style(_theme: &iced::Theme) -> iced::widget::container::Style {
    fill(Palette::tokens().canvas)
}

pub(super) fn fill(color: iced::Color) -> iced::widget::container::Style {
    iced::widget::container::Style {
        background: Some(Background::Color(color)),
        ..Default::default()
    }
}

pub fn icon_btn_style(
    _theme: &iced::Theme,
    status: iced::widget::button::Status,
    active: bool,
) -> iced::widget::button::Style {
    let t = Palette::tokens();
    iced::widget::button::Style {
        background: if active {
            Some(Background::Color(t.accent_soft))
        } else if matches!(status, iced::widget::button::Status::Hovered) {
            Some(Background::Color(t.hover))
        } else {
            None
        },
        text_color: t.text,
        border: Border {
            radius: RADIUS_SM.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}
