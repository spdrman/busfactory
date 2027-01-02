use busfactory_tui::Theme;
use ratatui::style::Color;

fn luminance(c: Color) -> f64 {
    let Color::Rgb(r, g, b) = c else {
        panic!("not rgb: {c:?}")
    };
    let [r, g, b] = [r, g, b].map(|v| {
        let v = f64::from(v) / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn contrast(a: Color, b: Color) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[test]
fn the_version_text_meets_4_5_on_the_header_background_in_both_themes_1045() {
    for (name, t) in [("recording", Theme::recording()), ("light", Theme::light())] {
        for (what, fg) in [("version", t.dim_text), ("mismatch", t.warn)] {
            let ratio = contrast(fg, t.bg);
            println!("{name}: {what} on bg = {ratio:.2}");
            assert!(ratio >= 4.5, "{name}: {what} on bg is {ratio:.2}");
        }
    }
}
