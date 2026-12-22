//! Height metrics for editors that hold one logical line but wrap it while
//! edited (the URL bar, header value cells).
//!
//! A wrapped textarea has to reserve its lines before the editor lays them
//! out, so the row around it can grow. Both the row and the editor derive
//! their height from the same estimate here, so they cannot disagree about
//! how many lines the text takes.

/// Width `text` renders at in the monospace face at `size` px.
pub fn text_width(text: &str, size: f32) -> f32 {
    // JetBrains Mono advances ASCII by 0.6 em. Allow for wider fallback glyphs
    // so addresses with Unicode paths still have room to scroll to the end.
    text.chars()
        .map(|c| if c.is_ascii() { 0.6 } else { 1.25 })
        .sum::<f32>()
        * size
}

/// Display lines `text` needs when wrapped into `available_width` pixels at
/// `size` px. Word-or-glyph wrapping has nowhere to break a URL or a token
/// but at a glyph, which is what this counts.
pub fn wrapped_lines(text: &str, available_width: f32, size: f32) -> usize {
    let available = available_width.max(size);
    text.lines()
        .map(|line| ((text_width(line, size) / available).ceil() as usize).max(1))
        .sum::<usize>()
        .max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::text_md;

    #[test]
    fn widths_follow_the_monospace_advance() {
        assert!((text_width("0", text_md()) - 0.6 * text_md()).abs() < 0.01);
        // A wide fallback glyph may take double the advance.
        assert!(text_width("中", text_md()) > text_width("x", text_md()));
    }

    #[test]
    fn a_short_line_is_one_line() {
        assert_eq!(wrapped_lines("https://a.test", 600.0, text_md()), 1);
    }

    #[test]
    fn a_narrower_field_takes_more_lines() {
        let text = "http://localhost:8086/dop-ai-gateway/v1/qwenwork/chat/completions";
        assert!(wrapped_lines(text, 200.0, text_md()) > wrapped_lines(text, 700.0, text_md()));
    }

    #[test]
    fn a_smaller_face_takes_fewer_lines() {
        // 200 ASCII glyphs need 1 line at 12 px but spill to 2 at 13 px in a
        // 1450 px field.
        let text = "x".repeat(200);
        assert_eq!(wrapped_lines(&text, 1450.0, 12.0), 1);
        assert_eq!(wrapped_lines(&text, 1450.0, text_md()), 2);
    }

    #[test]
    fn empty_text_still_takes_a_line() {
        assert_eq!(wrapped_lines("", 600.0, text_md()), 1);
    }
}
