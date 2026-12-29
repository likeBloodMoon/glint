use std::borrow::Cow;

const ELLIPSIS: char = '…';

/// Shorten `text` to `max_width` by replacing its middle with "…", so the start and the extension survive.
/// Returns an empty string when not even the ellipsis fits.
pub fn elide_middle(text: &str, max_width: f32, mut char_width: impl FnMut(char) -> f32) -> Cow<'_, str> {
    if text.chars().map(&mut char_width).sum::<f32>() <= max_width {
        return Cow::Borrowed(text);
    }
    let mut room = max_width - char_width(ELLIPSIS);
    if room.is_nan() || room < 0.0 {
        return Cow::Borrowed("");
    }

    let mut middle = text.chars();
    let (mut head_w, mut tail_w) = (0.0, 0.0);
    let (mut head, mut tail) = (0, text.len());
    loop {
        let from_head = head_w <= tail_w;
        let Some(c) = (if from_head { middle.next() } else { middle.next_back() }) else { break };
        let w = char_width(c);
        if w > room {
            break;
        }
        room -= w;
        if from_head {
            head_w += w;
            head += c.len_utf8();
        } else {
            tail_w += w;
            tail -= c.len_utf8();
        }
    }
    Cow::Owned(format!("{}{ELLIPSIS}{}", text[..head].trim_end(), text[tail..].trim_start()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elide(text: &str, max: f32) -> Cow<'_, str> {
        elide_middle(text, max, |_| 1.0)
    }

    #[test]
    fn short_text_is_borrowed_unchanged() {
        assert!(matches!(elide("cat.jpg", 7.0), Cow::Borrowed("cat.jpg")));
        assert_eq!(elide("", 0.0), "");
    }

    #[test]
    fn long_text_keeps_both_ends() {
        assert_eq!(elide("abcdefghij.jpg", 9.0), "abcd….jpg");
        assert_eq!(elide("abcdefghij", 4.0), "ab…j");
    }

    #[test]
    fn multibyte_text_is_cut_on_char_boundaries() {
        assert_eq!(elide("űőáéíóöüűő.png", 9.0), "űőáé….png");
        assert_eq!(elide("写真写真写真写真", 5.0), "写真…写真");
    }

    #[test]
    fn tiny_or_invalid_widths() {
        assert_eq!(elide("abcdef", 1.0), "…");
        assert_eq!(elide("abcdef", 0.5), "");
        assert_eq!(elide("abcdef", -3.0), "");
        assert_eq!(elide("abcdef", f32::NAN), "");
    }

    #[test]
    fn never_wider_than_allowed() {
        let width = |c: char| if c.is_ascii_uppercase() { 9.0 } else { 5.5 };
        let name = "IMG_2026_Loser Panorama WIDE final (2).jpeg";
        for max in 0..260 {
            let out = elide_middle(name, max as f32, width);
            assert!(out.chars().map(width).sum::<f32>() <= max as f32, "{max}: {out}");
        }
    }
}
