const WIDTH: usize = 72;
const QUOTED: usize = 120;

pub fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

pub fn quoted(text: &str) -> String {
    let mut out = String::from('"');
    let long = text.chars().count();
    for c in text.chars().take(QUOTED) {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '"' | '\\' => out.extend(['\\', c]),
            c if is_hidden(c) => {}
            c => out.push(c),
        }
    }
    out.push('"');
    if long > QUOTED {
        out.push_str(&format!(" (SHORTENED, {long} characters)"));
    }
    out
}

pub fn boxed(text: &str, most: usize) -> String {
    let text = text.replace("\r\n", "\n");
    let hidden = text
        .chars()
        .filter(|c| !matches!(c, '\n' | '\t') && is_hidden(*c))
        .count();
    let mut rows = Vec::new();
    for line in text.lines() {
        let (mut row, mut wide) = (String::new(), 0);
        for c in line
            .replace('\t', "    ")
            .chars()
            .filter(|c| !is_hidden(*c))
        {
            let width = if c.is_ascii() { 1 } else { 2 };
            if wide + width > WIDTH {
                rows.push(std::mem::take(&mut row));
                wide = 0;
            }
            row.push(c);
            wide += width;
        }
        rows.push(row);
    }
    let mut out = format!(
        "  +-- {} characters in {} lines",
        text.chars().count(),
        text.lines().count()
    );
    if hidden > 0 {
        out.push_str(&format!(
            ", {hidden} HIDDEN CHARACTERS that are not shown here"
        ));
    }
    out.push('\n');
    for row in rows.iter().take(most) {
        out.push_str(&format!("  | {row}\n"));
    }
    out.push_str(&match rows.len().saturating_sub(most) {
        0 => "  +--\n".to_owned(),
        left => format!("  +-- SHORTENED, {left} more lines like these: type all to see them\n"),
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_800_what_cannot_be_seen_is_left_out_and_said() {
        let evil = "a\u{1b}[2J\u{202e}b\u{2028}c\u{e0041}d\u{9b}e\r\nf";
        assert_eq!(quoted(evil), "\"a[2Jbcde\\nf\"");
        let shown = boxed(evil, 10);
        assert!(shown.contains("5 HIDDEN CHARACTERS"), "{shown}");
        assert!(shown.contains("  | a[2Jbcde\n  | f\n  +--\n"), "{shown}");
        let long = quoted(&" ".repeat(400));
        assert!(long.ends_with("\" (SHORTENED, 400 characters)"), "{long}");
        assert_eq!(quoted("say \"hi\" \\"), "\"say \\\"hi\\\" \\\\\"");
    }

    #[test]
    fn issue_800_every_character_that_shows_nothing_is_hidden_and_counted() {
        for c in "\u{115f}\u{1160}\u{17b4}\u{17b5}\u{180b}\u{180f}\u{2800}\u{3164}\u{fe00}\u{fe0f}\u{ffa0}\u{fff0}\u{fff8}\u{13430}\u{1343f}\u{1bca0}\u{1bca3}\u{1d173}\u{1d17a}".chars() {
            assert!(is_hidden(c), "{c:?}");
            assert_eq!(quoted(&format!("a{c}b")), "\"ab\" (1 hidden)", "{c:?}");
        }
        for c in "aé漢😀ש|\u{301}".chars() {
            assert!(!is_hidden(c), "{c:?}");
        }
    }

    #[test]
    fn issue_800_every_line_of_a_text_stays_inside_its_border() {
        let text = format!(
            "{}\n  +--\nStop \"b\"\n{}",
            "x".repeat(200),
            "漢".repeat(100)
        );
        let shown = boxed(&text, 100);
        let inside: Vec<&str> = shown.lines().skip(1).collect();
        let (last, rows) = inside.split_last().unwrap();
        assert_eq!(*last, "  +--");
        for row in rows {
            assert!(row.starts_with("  | "), "{row}");
            let wide: usize = row.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
            assert!(wide <= 76, "{row}");
        }
    }

    #[test]
    fn issue_800_a_long_text_is_shortened_and_says_how_to_see_the_rest() {
        let text = "line\n".repeat(90);
        let shown = boxed(&text, 40);
        assert!(shown.contains("450 characters in 90 lines"), "{shown}");
        assert!(shown.contains("SHORTENED, 50 more"), "{shown}");
        assert!(!boxed(&text, usize::MAX).contains("SHORTENED"));
    }
}
