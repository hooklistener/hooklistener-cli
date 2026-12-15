//! Terminal display budgets are in cells. Keep the original value for copying.
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(crate) fn prefix(text: &str, budget: usize) -> &str {
    let mut used = 0;
    for (offset, cluster) in text.grapheme_indices(true) {
        used += cluster.width();
        if used > budget {
            return &text[..offset];
        }
    }
    text
}

pub(crate) fn suffix(text: &str, budget: usize) -> &str {
    let mut used = 0;
    for (offset, cluster) in text.grapheme_indices(true).rev() {
        used += cluster.width();
        if used > budget {
            return &text[offset + cluster.len()..];
        }
    }
    text
}

pub fn middle(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if prefix(text, width).len() == text.len() {
        return text.to_owned();
    }
    let left = prefix(text, width / 2);
    let right = suffix(text, width - left.width() - 1);
    format!("{left}…{right}")
}

pub fn input(text: &str, width: usize) -> String {
    match width {
        0 => String::new(),
        1 => "▎".into(),
        _ if suffix(text, width - 1).len() == text.len() => format!("{text}▎"),
        _ => format!("…{}▎", suffix(text, width - 2)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fits_graphemes_and_keeps_caret_and_suffix() {
        for width in 0..28 {
            for s in ["a👩🏽‍💻b", "abcde\u{301}👩🏽‍💻界👩🏽‍💻", "東京👩🏽‍💻test👩🏽‍💻", ""]
            {
                for projected in [middle(s, width), input(s, width)] {
                    assert!(projected.width() <= width);
                    assert!(!projected.replace("👩🏽‍💻", "").contains(['👩', '🏽', '💻']));
                }
            }
        }
        assert_eq!(input("abcdef👩🏽‍💻", 4), "…👩🏽‍💻▎");
        assert_eq!(middle("abcd12345xyz", 7), "abc…xyz");
    }
}
