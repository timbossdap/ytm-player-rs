//! Small text helpers shared by the UI and CLI.

use unicode_width::UnicodeWidthChar;

/// Truncate to `max` display cells, appending an ellipsis when cut.
pub fn truncate(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let mut width = 0;
    let mut out = String::new();
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if width + w > max.saturating_sub(1) {
            out.push('…');
            return out;
        }
        width += w;
        out.push(ch);
    }
    out
}

/// Truncate without an ellipsis (column cells that have their own padding).
pub fn clip(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let mut width = 0;
    let mut out = String::new();
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if width + w > max {
            break;
        }
        width += w;
        out.push(ch);
    }
    out
}

#[cfg(test)]
pub fn pad_right(text: &str, width: usize) -> String {
    let clipped = clip(text, width);
    let used: usize = clipped.chars().map(|c| c.width().unwrap_or(0)).sum();
    let mut out = clipped;
    out.push_str(&" ".repeat(width.saturating_sub(used)));
    out
}

/// Parse "1:30", "90", "+10", "-10" into either relative or absolute seconds.
#[derive(Debug, PartialEq)]
pub enum SeekTarget {
    Relative(f64),
    Absolute(f64),
}

pub fn parse_seek(input: &str) -> Option<SeekTarget> {
    let input = input.trim();
    if let Some(rest) = input.strip_prefix('+') {
        if rest.starts_with('+') || rest.starts_with('-') {
            return None;
        }
        return rest.parse::<f64>().ok().map(SeekTarget::Relative);
    }
    if let Some(rest) = input.strip_prefix('-') {
        if rest.starts_with('+') || rest.starts_with('-') {
            return None;
        }
        return rest.parse::<f64>().ok().map(|v| SeekTarget::Relative(-v));
    }
    if input.contains(':') {
        let mut seconds = 0f64;
        for part in input.split(':') {
            let value = part.parse::<f64>().ok()?;
            seconds = seconds * 60.0 + value;
        }
        return Some(SeekTarget::Absolute(seconds));
    }
    input.parse::<f64>().ok().map(SeekTarget::Absolute)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_respects_width() {
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("hello world", 8), "hello w…");
        assert_eq!(clip("hello", 3), "hel");
        assert_eq!(pad_right("a", 3), "a  ");
    }

    #[test]
    fn seek_parsing() {
        assert_eq!(parse_seek("+10"), Some(SeekTarget::Relative(10.0)));
        assert_eq!(parse_seek("--5"), None);
        assert_eq!(parse_seek("-5"), Some(SeekTarget::Relative(-5.0)));
        assert_eq!(parse_seek("1:30"), Some(SeekTarget::Absolute(90.0)));
        assert_eq!(parse_seek("1:00:05"), Some(SeekTarget::Absolute(3605.0)));
        assert_eq!(parse_seek("42"), Some(SeekTarget::Absolute(42.0)));
    }
}
