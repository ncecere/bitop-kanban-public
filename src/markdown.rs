//! Renders Markdown notes to HTML that is safe to put in a page.

use pulldown_cmark::{Options, Parser, html};
use topcoat::view::Unescaped;

/// Renders Markdown and removes anything that could run script, so notes written by one
/// person are safe to show to another.
pub fn render(markdown: &str) -> Unescaped<String> {
    render_with(markdown, false)
}

/// `line_breaks` keeps every line break someone typed, which is what a comment wants.
fn render_with(markdown: &str, line_breaks: bool) -> Unescaped<String> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    let mut unsafe_html = String::new();
    let parser = Parser::new_ext(markdown, options).map(|event| match event {
        pulldown_cmark::Event::SoftBreak if line_breaks => pulldown_cmark::Event::HardBreak,
        // HTML typed into the text is shown as it was typed, not built into the page.
        pulldown_cmark::Event::Html(html) | pulldown_cmark::Event::InlineHtml(html) => {
            pulldown_cmark::Event::Text(html)
        }
        other => other,
    });
    html::push_html(&mut unsafe_html, parser);

    let clean = ammonia::Builder::default()
        .add_tags(["input"])
        .add_tag_attributes("input", ["type", "checked", "disabled"])
        .add_tag_attributes("code", ["class"])
        .link_rel(Some("noopener noreferrer nofollow"))
        .set_tag_attribute_value("a", "target", "_blank")
        .clean(&unsafe_html)
        .to_string();
    // The sanitizer's output is what makes skipping the escaping sound.
    Unescaped::new_unchecked(clean)
}

/// The words of some Markdown on one line, without its marks, for a short preview.
pub fn plain(markdown: &str) -> String {
    use pulldown_cmark::Event;
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut words = String::new();
    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Text(text) | Event::Code(text) | Event::Html(text) | Event::InlineHtml(text) => words.push_str(&text),
            Event::SoftBreak | Event::HardBreak | Event::End(_) => words.push(' '),
            _ => {}
        }
    }
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Renders a comment and marks where it names one of `people` with `@`.
pub fn render_comment(markdown: &str, people: &[&str]) -> Unescaped<String> {
    let html = render_with(markdown, true);
    // Longest names first, so "@Sam Rivera" wins over "@Sam".
    let mut words: Vec<String> = people
        .iter()
        .flat_map(|name| [Some(name.trim()), name.split_whitespace().next()])
        .flatten()
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    words.sort_by_key(|word| std::cmp::Reverse(word.len()));
    words.dedup();

    let lower = html.to_lowercase();
    // Lowercasing can change a text's length. Then leave it as it is.
    if !html.contains('@') || lower.len() != html.len() {
        return html;
    }
    let mut out = String::with_capacity(html.len() + 64);
    let mut in_tag = false;
    let mut at = 0;
    while at < html.len() {
        let rest = &html[at..];
        let Some(letter) = rest.chars().next() else { break };
        match letter {
            '<' => in_tag = true,
            '>' => in_tag = false,
            '@' if !in_tag => {
                let after = &lower[at + 1..];
                let named = words.iter().find(|word| {
                    after.starts_with(word.as_str())
                        && !after[word.len()..].chars().next().is_some_and(char::is_alphanumeric)
                });
                if let Some(word) = named {
                    let end = at + 1 + word.len();
                    out.push_str("<span class=\"mention\">");
                    out.push_str(&html[at..end]);
                    out.push_str("</span>");
                    at = end;
                    continue;
                }
            }
            _ => {}
        }
        out.push(letter);
        at += letter.len_utf8();
    }
    // The sanitizer's output with spans added around text it already escaped.
    Unescaped::new_unchecked(out)
}

/// Renders Markdown whose checklist boxes can be ticked. The page sends each click to
/// the server, which changes the text.
pub fn render_checkable(markdown: &str) -> Unescaped<String> {
    let html = render(markdown).replace("<input disabled=\"\" ", "<input ");
    // Still the sanitizer's output, with one attribute it allowed taken away.
    Unescaped::new_unchecked(html)
}

#[cfg(test)]
mod tests {
    use super::render;

    fn html(markdown: &str) -> String {
        format!("{:?}", render(markdown))
    }

    #[test]
    fn renders_the_usual_markdown() {
        let out = html("## Scope\n\n- [x] done\n- [ ] todo\n\n```json\n{}\n```\n\n**bold** `code`");
        assert!(out.contains("<h2>Scope</h2>"), "{out}");
        assert!(out.contains("checkbox"), "{out}");
        assert!(out.contains("language-json"), "{out}");
        assert!(out.contains("<strong>bold</strong>"), "{out}");
    }

    #[test]
    fn previews_are_plain_words() {
        assert_eq!(super::plain("The validator flattens `items` **too** early.\n\n- [ ] one\n- two"), "The validator flattens items too early. one two");
    }

    #[test]
    fn strips_scripts_and_handlers() {
        let out = html("<script>alert(1)</script><img src=x onerror=alert(1)>\n\n[x](javascript:alert(1))");
        assert!(!out.contains("<script"), "{out}");
        // Typed HTML stays text: no image is built from it.
        assert!(!out.contains("<img"), "{out}");
        assert!(out.contains("&lt;img"), "{out}");
        // The link survives as text, but it must not point anywhere.
        assert!(!out.contains("href"), "{out}");
    }
}
