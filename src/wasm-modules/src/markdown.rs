use pulldown_cmark::{Options, Parser};
use wasm_bindgen::prelude::wasm_bindgen;

/// Renders the given markdown input to a sanitized HTML.
#[wasm_bindgen]
#[must_use]
pub fn render_markdown(markdown: &str) -> String {
    let parser = Parser::new_ext(markdown, Options::all());
    // this capacity is not exactly right, but it is a lot closer than just `String::new()`
    let mut html_output = String::with_capacity(markdown.len());
    pulldown_cmark::html::push_html(&mut html_output, parser);

    ammonia::Builder::default()
        .add_generic_attributes(&["align", "cellpadding", "cellspacing", "id"])
        .add_tags(&["input"])
        .add_tag_attributes("input", &["disabled", "checked"])
        .add_tag_attribute_values("input", "type", &["checkbox"])
        .set_tag_attribute_value("a", "target", "_blank")
        .clean(&html_output)
        .to_string()
        .trim()
        .to_string()
}

/// Sanitizes HTML. Only leaves data that would fit into a `div` and gets rid of `head`, `body`,
/// and so on. Keeps inline `style`s.
#[wasm_bindgen]
#[must_use]
pub fn sanitize_html(input: &str) -> String {
    ammonia::Builder::default()
        .add_generic_attributes(&["align", "cellpadding", "cellspacing", "id", "style"])
        .add_tags(&["input", "path", "svg"])
        .add_tag_attributes("input", &["disabled", "checked"])
        .add_tag_attributes("path", &["d", "stroke-linecap", "stroke-linejoin"])
        .add_tag_attributes(
            "svg",
            &[
                "fill",
                "height",
                "opacity",
                "stroke",
                "stroke-width",
                "viewBox",
                "width",
            ],
        )
        .add_tag_attribute_values("input", "type", &["checkbox"])
        .set_tag_attribute_value("a", "target", "_blank")
        .clean(input)
        .to_string()
        .trim()
        .to_string()
}
