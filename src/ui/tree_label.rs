//! Single-line labels that never wrap.
//!
//! iced can neither ellipsize nor report laid-out text widths to a view, so
//! overflow is predicted from the bundled fonts' glyph advances. Kerning and
//! fallback fonts are ignored; the tooltip gate keeps a margin
//! ([`OVERFLOW_SLACK_PX`]) so the estimate errs toward fewer popups.

use iced::widget::{container, text, tooltip::Position};
use iced::{Color, Element, Font, Length, Padding};

use crate::consts::{HOVER_TIP_BYTES, LABEL_RENDER_LIMIT, OVERFLOW_SLACK_PX};
use crate::services::format::head_capped;
use crate::ui::components::tooltip::tooltip_at;
use crate::ui::theme::{MONO, Tokens, UI_FONT, UI_FONT_MEDIUM};

const ELLIPSIS: char = '…';
/// JetBrains Mono advances every glyph by exactly this many em.
const MONO_ADVANCE_EM: f32 = 0.6;
/// Missing glyphs are often full-width CJK characters. Using the mean
/// Latin advance lets those labels paint over the tab's close control.
const FALLBACK_ADVANCE_EM: f32 = 1.0;
/// Ascent used when a bundled font cannot be parsed.
const FALLBACK_ASCENT_EM: f32 = 1.0;
/// iced's default line height, a factor of the font size.
const DEFAULT_LINE_HEIGHT: f32 = 1.3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Face {
    Regular,
    Medium,
    Mono,
}

type ParsedFace = Option<ttf_parser::Face<'static>>;

impl Face {
    pub fn font(self) -> Font {
        match self {
            Face::Regular => UI_FONT,
            Face::Medium => UI_FONT_MEDIUM,
            Face::Mono => MONO,
        }
    }

    fn parsed(self) -> Option<&'static ttf_parser::Face<'static>> {
        static REGULAR: std::sync::OnceLock<ParsedFace> = std::sync::OnceLock::new();
        static MEDIUM: std::sync::OnceLock<ParsedFace> = std::sync::OnceLock::new();
        static MONO_FACE: std::sync::OnceLock<ParsedFace> = std::sync::OnceLock::new();
        let (cell, data): (&std::sync::OnceLock<ParsedFace>, &'static [u8]) = match self {
            Face::Regular => (
                &REGULAR,
                include_bytes!("../../assets/fonts/Inter-Regular.ttf"),
            ),
            Face::Medium => (
                &MEDIUM,
                include_bytes!("../../assets/fonts/Inter-Medium.ttf"),
            ),
            Face::Mono => (
                &MONO_FACE,
                include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf"),
            ),
        };
        cell.get_or_init(|| ttf_parser::Face::parse(data, 0).ok())
            .as_ref()
    }

    /// The font's ascent at `size` px: from the line box's top to the
    /// baseline, where the shaper puts it.
    fn ascent(self, size: f32) -> f32 {
        let ratio = self.parsed().map_or(FALLBACK_ASCENT_EM, |face| {
            f32::from(face.ascender()) / f32::from(face.units_per_em())
        });
        size * ratio
    }

    /// Advance of `c` at `size` px.
    pub fn advance(self, c: char, size: f32) -> f32 {
        if self == Face::Mono {
            return size * MONO_ADVANCE_EM;
        }
        let Some(face) = self.parsed() else {
            return size * FALLBACK_ADVANCE_EM;
        };
        let scale = size / f32::from(face.units_per_em());
        face.glyph_index(c)
            .and_then(|glyph| face.glyph_hor_advance(glyph))
            .map_or(size * FALLBACK_ADVANCE_EM, |adv| f32::from(adv) * scale)
    }
}

/// How far to lower `size`/`face` text so its baseline meets
/// `base_size`/`base_face` text beside it when a row centers both line
/// boxes. Centering boxes is not centering baselines: the bundled fonts
/// ascend by different fractions of their size, so a smaller label rides
/// high by the difference. A positive result moves the smaller text down.
pub fn baseline_shift(base_size: f32, base_face: Face, size: f32, face: Face) -> f32 {
    baseline_shift_in(
        DEFAULT_LINE_HEIGHT * base_size,
        base_size,
        base_face,
        size,
        face,
    )
}

/// [`baseline_shift`] when the neighbour's line box is not the default
/// 1.3× its size, but an explicit height (text drawn with a line height).
pub fn baseline_shift_in(
    base_line: f32,
    base_size: f32,
    base_face: Face,
    size: f32,
    face: Face,
) -> f32 {
    (DEFAULT_LINE_HEIGHT * size - base_line) / 2.0 + base_face.ascent(base_size) - face.ascent(size)
}

/// Wraps `label` so a vertically centered row lands its baseline where
/// [`baseline_shift`] says it belongs.
pub fn on_baseline<'a, M: 'a>(label: impl Into<Element<'a, M>>, shift: f32) -> Element<'a, M> {
    if shift.abs() < 0.5 {
        return label.into();
    }
    // The row centers this container; half its top padding becomes the shift.
    let padding = if shift > 0.0 {
        Padding {
            top: 2.0 * shift,
            ..Padding::ZERO
        }
    } else {
        Padding {
            bottom: -2.0 * shift,
            ..Padding::ZERO
        }
    };
    container(label).padding(padding).into()
}

/// A label with its glyph edges measured once, so fitting it to a width
/// is a binary search with no font lookups.
#[derive(Debug, Clone, PartialEq)]
pub struct Measured {
    text: String,
    size: f32,
    face: Face,
    /// `(byte end, x end)` per char; names past [`LABEL_RENDER_LIMIT`] bytes
    /// are measured only that far.
    edges: Vec<(usize, f32)>,
}

impl Measured {
    pub fn new(text: impl Into<String>, size: f32, face: Face) -> Self {
        let text = text.into();
        let mut x = 0.0;
        let edges = text
            .char_indices()
            .take_while(|&(i, _)| i < LABEL_RENDER_LIMIT)
            .map(|(i, c)| {
                x += face.advance(c, size);
                (i + c.len_utf8(), x)
            })
            .collect();
        Measured {
            text,
            size,
            face,
            edges,
        }
    }

    pub fn into_text(self) -> String {
        self.text
    }

    pub fn width(&self) -> f32 {
        self.edges.last().map_or(0.0, |&(_, x)| x)
    }

    fn fits(&self, budget: f32) -> bool {
        let measured_all = self.edges.last().map_or(0, |&(end, _)| end) == self.text.len();
        measured_all && self.width() <= budget + OVERFLOW_SLACK_PX
    }

    /// `None` when the whole text fits `budget`, else the longest prefix
    /// that fits together with a trailing "…".
    pub fn fitted(&self, budget: f32) -> Option<String> {
        if self.fits(budget) {
            return None;
        }
        let room = budget - self.face.advance(ELLIPSIS, self.size);
        let kept = self.edges.partition_point(|&(_, x)| x <= room);
        let end = kept.checked_sub(1).map_or(0, |i| self.edges[i].0);
        let mut cut = String::with_capacity(end + ELLIPSIS.len_utf8());
        cut.push_str(&self.text[..end]);
        cut.push(ELLIPSIS);
        Some(cut)
    }

    /// The label as a single line filling its row. `fitted` is what
    /// [`Measured::fitted`] returned; a cut label shows the full text in a
    /// tooltip.
    pub fn view<'a, M: 'a>(
        &self,
        fitted: Option<&str>,
        color: Color,
        t: &'a Tokens,
    ) -> Element<'a, M> {
        let label = text(fitted.unwrap_or(&self.text).to_owned())
            .size(self.size)
            .font(self.face.font())
            .color(color)
            .width(Length::Fill)
            .wrapping(iced_core::text::Wrapping::None);
        if fitted.is_some() {
            tooltip_at(t, label, tip_text(&self.text), None, Position::FollowCursor)
        } else {
            label.into()
        }
    }
}

/// Tooltip text, capped: tooltips shape their whole content.
fn tip_text(s: &str) -> String {
    let head = head_capped(s, HOVER_TIP_BYTES);
    if head.len() == s.len() {
        s.to_owned()
    } else {
        format!("{head}{ELLIPSIS}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn width_of(s: &str, size: f32, face: Face) -> f32 {
        Measured::new(s, size, face).width()
    }

    #[test]
    fn wide_glyphs_measure_wider_than_narrow_ones() {
        let narrow = width_of("iiiiii", 12.0, Face::Regular);
        let wide = width_of("mmmmmm", 12.0, Face::Regular);
        assert!(wide > narrow * 1.5, "m-run {wide} vs i-run {narrow}");
        assert!(
            width_of("Get user", 13.0, Face::Medium) >= width_of("Get user", 13.0, Face::Regular)
        );
    }

    #[test]
    fn chinese_labels_reserve_a_full_em_per_character() {
        for face in [Face::Regular, Face::Medium] {
            let label = Measured::new("获取用户信息", 13.0, face);
            assert_eq!(label.width(), 78.0);
            assert!(label.fitted(56.0).is_some());
        }
    }

    #[test]
    fn fitting_text_is_kept_whole() {
        let label = Measured::new("Get user", 12.0, Face::Regular);
        assert_eq!(label.fitted(label.width()), None);
    }

    #[test]
    fn overflowing_text_is_cut_with_an_ellipsis_within_budget() {
        let label = Measured::new(
            "a-quite-long-endpoint-name-for-testing",
            12.0,
            Face::Regular,
        );
        let cut = label.fitted(100.0).expect("too long for 100 px");
        assert!(cut.ends_with(ELLIPSIS), "expected ellipsis, got {cut:?}");
        assert!(width_of(&cut, 12.0, Face::Regular) <= 100.0 + 0.5);
    }

    #[test]
    fn a_budget_that_fits_nothing_still_shows_the_ellipsis() {
        assert_eq!(
            Measured::new("Health check", 12.0, Face::Regular)
                .fitted(0.0)
                .as_deref(),
            Some("…")
        );
    }

    #[test]
    fn cuts_never_split_a_char() {
        for name in [
            "héllo-wörld-énough-chars-to-overflow-the-budget".to_owned(),
            "🎉".repeat(60),
            "日本語のコミットメッセージ".repeat(8),
        ] {
            assert!(
                Measured::new(name, 12.0, Face::Regular)
                    .fitted(60.0)
                    .is_some_and(|c| c.ends_with(ELLIPSIS))
            );
        }
    }

    #[test]
    fn mono_advances_are_exact() {
        assert!((width_of("OPTIONS", 10.0, Face::Mono) - 42.0).abs() < 1e-3);
    }

    #[test]
    fn a_smaller_label_is_lowered_to_meet_the_baseline_beside_it() {
        use crate::ui::theme::{text_caption, text_md};

        // 14 px Inter beside 12 px JetBrains Mono: Inter's taller ascent
        // almost exactly cancels the shorter mono line box, so box-centering
        // lands their baselines within a fraction of a pixel.
        let shift = baseline_shift(text_md(), Face::Regular, text_caption(), Face::Mono);
        assert!(shift.abs() < 0.1, "shift {shift}");
        // Same size and face needs no correction.
        assert_eq!(
            baseline_shift(text_caption(), Face::Mono, text_caption(), Face::Mono),
            0.0
        );
        // A label larger than its neighbour is raised instead.
        assert!(baseline_shift(text_caption(), Face::Mono, text_md(), Face::Regular) < 0.0);
    }

    #[test]
    fn huge_names_are_measured_and_tipped_in_bounded_time() {
        let name = "x".repeat(5_000_000);
        let label = Measured::new(name.clone(), 12.0, Face::Regular);
        assert!(label.edges.len() <= LABEL_RENDER_LIMIT);
        assert!(
            label.fitted(f32::MAX / 2.0).is_some(),
            "an unmeasured tail is never claimed to fit"
        );
        assert!(tip_text(&name).len() <= HOVER_TIP_BYTES + ELLIPSIS.len_utf8());
    }
}
