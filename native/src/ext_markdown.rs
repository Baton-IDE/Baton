//! Markdown of an extension's page (`Body::Markdown`), with the look of the chat but without images: loading one
//! would let an extension without permissions send data out.

use std::rc::Rc;

use baton_ext::page::{Body, Page};
use gpui::{
    App, AppContext as _, Context, Entity, ImageCacheError, ImageSource, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, ScrollEvent, SharedString, Styled as _, Window, div, px,
};
use gpui_component::{
    ElementExt as _,
    text::{MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, TextView, TextViewState, markdown_ast::Node},
};

use crate::{chat_pane::markdown, ext_part::Part, theme::tokens};

const FONT: f32 = 14.;
const PADDING: f32 = 16.;
const READING_WIDTH: f32 = 760.;
/// Characters of an image's text; it is drawn on one line.
const MAX_ALT: usize = 80;

pub struct ExtMarkdown {
    part: Part,
    state: Entity<TextViewState>,
    /// Of the whole view, as last drawn.
    width: Pixels,
}

impl ExtMarkdown {
    pub fn new(part: Part, page: Rc<Page>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| TextViewState::markdown(source(&part, &page), cx));
        Self { part, state, width: px(0.) }
    }

    /// The page was sent again.
    pub fn set_page(&mut self, page: Rc<Page>, _window: &mut Window, cx: &mut Context<Self>) {
        // Does nothing for the same text, which keeps the scroll and the selection.
        self.state.update(cx, |state, cx| state.set_text(source(&self.part, &page), cx));
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.read(cx).focus_handle().clone().focus(window, cx);
    }

    /// The text scrolls by itself; this is for the margins beside it.
    fn scroll_margin(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let text = state.bounds();
        if event.position.x < text.left() || event.position.x >= text.right() {
            state.list_state().scroll_by(-event.delta.pixel_delta(window.line_height()).y);
            cx.notify();
        }
    }
}

fn source<'a>(part: &Part, page: &'a Page) -> &'a str {
    match part.body(page) {
        Some(Body::Markdown { text }) => text,
        _ => "",
    }
}

/// The chat's markdown with every image replaced by its text.
fn without_images(state: &Entity<TextViewState>, cx: &App) -> TextView {
    markdown(state, FONT, cx)
        .markdown_extensions(MarkdownExtensions::default().plugin(ImageText))
        // This is what guarantees it: the library asks here for each image, whatever it was written as, before it
        // loads or decodes anything. Those of raw HTML get their text from the library, as images that failed.
        .image_source(|_| {
            ImageSource::from(|_: &mut Window, _: &mut App| Some(Err(ImageCacheError::Asset("images are not loaded".into()))))
        })
}

/// Shows `![alt](url)` and `![alt][reference]` as their text.
struct ImageText;

impl MarkdownPlugin for ImageText {
    fn name(&self) -> &str {
        "image-text"
    }

    fn parse(&self, node: &Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let alt = match node {
            Node::Image(image) => &image.alt,
            Node::ImageReference(image) => &image.alt,
            _ => return None,
        };
        Some(MarkdownNode::new("image-text", ()).text(image_text(alt)))
    }
}

fn image_text(alt: &str) -> SharedString {
    let alt = alt.split_whitespace().collect::<Vec<_>>().join(" ");
    if alt.is_empty() {
        t!("Image").into()
    } else if alt.chars().count() > MAX_ALT {
        format!("{}…", alt.chars().take(MAX_ALT - 1).collect::<String>()).into()
    } else {
        alt.into()
    }
}

impl Render for ExtMarkdown {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        let side = ((self.width - px(READING_WIDTH)) / 2.).max(px(PADDING));
        let (this, width) = (cx.entity().downgrade(), self.width);
        div()
            .id("ext-markdown")
            .debug_selector(|| "ext-markdown".into())
            .size_full()
            .text_color(t.text)
            .on_scroll(cx.listener(Self::scroll_margin))
            .on_prepaint(move |bounds, _, cx| {
                if bounds.size.width == width {
                    return;
                }
                // Not while drawing, when a view can't ask to be drawn again.
                let this = this.clone();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.width = bounds.size.width;
                        cx.notify();
                    });
                });
            })
            .child(without_images(&self.state, cx).scrollable(true).px(side).py(px(PADDING)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{Image, ImageFormat, Modifiers, ScrollDelta, SharedUri, TestAppContext, VisualTestContext, point};
    use gpui_component::Root;
    use serde_json::json;

    use super::*;
    use crate::ext_host::tests::shown_part;

    fn page(text: &str) -> serde_json::Value {
        json!({ "body": { "type": "markdown", "text": text } })
    }

    fn show<'a>(text: &str, cx: &'a mut TestAppContext) -> (Entity<ExtMarkdown>, &'a mut VisualTestContext) {
        cx.update(gpui_component::init);
        let (part, page, _) = shown_part(page(text), "", cx);
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let shown = cx.new(|cx| ExtMarkdown::new(part, page, window, cx));
            view = Some(shown.clone());
            Root::new(shown, window, cx)
        });
        cx.run_until_parked();
        (view.unwrap(), cx)
    }

    fn set_text(view: &Entity<ExtMarkdown>, text: &str, cx: &mut VisualTestContext) {
        let page = Rc::new(Page::read(page(text)).unwrap());
        view.update_in(cx, |view, window, cx| view.set_page(page, window, cx));
        cx.run_until_parked();
    }

    fn drawn(view: &Entity<ExtMarkdown>, cx: &mut VisualTestContext) -> String {
        view.read_with(cx, |view, cx| view.state.read(cx).rendered_text().as_str().to_owned())
    }

    /// The chat's markdown, which loads images.
    struct WithImages(Entity<TextViewState>);

    impl Render for WithImages {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(markdown(&self.0, FONT, cx))
        }
    }

    const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'/>";

    #[gpui::test]
    fn images_are_never_loaded(cx: &mut TestAppContext) {
        let data = format!("data:image/svg+xml,{}", SVG.replace('<', "%3C").replace('>', "%3E").replace(' ', "%20"));
        // One address each, so that each is seen to be loaded without the protection.
        let text = format!(
            r#"Inline ![one](https://a.test/1.png) and ![nested [two] ![x](https://a.test/x.png)](https://a.test/2.png "Title").

![three][ref] ![Ref][] ![ref] ![](https://a.test/4.png) [![five](https://a.test/5.png)](https://a.test/page)

![file](file:///etc/hosts) ![path](/etc/hosts) ![data]({data})

# Heading ![six](<https://a.test/6.png>)

> - ![seven](https://a.test/7.png)

| a | b |
| --- | --- |
| ![eight](https://a.test/8.png) | <img src="https://a.test/9.png" alt="nine"> |

Text <IMG alt=ten SRC='https://a.test/10.png'> **![eleven](https://a.test/11.png)** <b><img src="https://a.test/12.png"></b>

<p align="center"><a href="https://a.test/page"><img
  width="50" src="https://a.test/13.png"></a></p>

<picture><source srcset="https://a.test/s.png"><img src="https://a.test/14.png" alt="fourteen"></picture>

Footnote[^1].

[^1]: ![fifteen](https://a.test/15.png)

[ref]: https://a.test/3.png
"#
        );
        let mut urls: Vec<String> = (1..=15).map(|n| format!("https://a.test/{n}.png")).collect();
        urls.extend(["file:///etc/hosts", "/etc/hosts"].map(str::to_owned));
        let loaded = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let embedded = ImageSource::Image(Arc::new(Image::from_bytes(ImageFormat::Svg, SVG.into())));
                let mut loaded: Vec<&str> =
                    urls.iter().map(String::as_str).filter(|url| ImageSource::from(SharedUri::from(url.to_string())).is_asset_cached(cx)).collect();
                loaded.extend(embedded.is_asset_cached(cx).then_some("data"));
                loaded.into_iter().map(str::to_owned).collect::<Vec<_>>()
            })
        };

        let (view, cx) = show(&text, cx);
        cx.simulate_resize(gpui::size(px(900.), px(3000.)));
        cx.run_until_parked();
        assert_eq!(loaded(cx), [""; 0]);
        let text_drawn = drawn(&view, cx);
        for alt in ["one", "nested [two]", "three", "Image", "five", "file", "path", "data", "six", "seven", "eight", "eleven", "fifteen"] {
            assert!(text_drawn.contains(alt), "{alt} in {text_drawn}");
        }

        // The same text without the protection: what the test looks at does tell.
        let (_, cx) = cx.cx.add_window_view(|_, cx| WithImages(cx.new(|cx| TextViewState::markdown(&text, cx))));
        cx.simulate_resize(gpui::size(px(900.), px(3000.)));
        cx.run_until_parked();
        assert_eq!(loaded(cx).len(), urls.len() + 1, "{:?}", loaded(cx));
    }

    #[gpui::test]
    fn code_and_plain_text_stay_as_they_are(cx: &mut TestAppContext) {
        let text = "Use `![a](b)` and \\![c](d)\n\n```md\n![a][ref]\n<img src=\"x\">\n```\n\n![undefined][nowhere]";
        let (view, cx) = show(text, cx);
        let drawn = drawn(&view, cx);
        for part in ["Use ![a](b) and !c", "![a][ref]\n<img src=\"x\">", "![undefined][nowhere]"] {
            assert!(drawn.contains(part), "{part} in {drawn}");
        }
    }

    #[test]
    fn an_image_is_told_by_its_text() {
        assert_eq!(image_text(" a\n b ").as_ref(), "a b");
        assert_eq!(image_text(" ").as_ref(), "Image");
        assert_eq!(image_text(&"가".repeat(500)).chars().count(), MAX_ALT);
    }

    #[gpui::test]
    fn only_web_and_mail_links_open(cx: &mut TestAppContext) {
        let click = |url: &str, cx: &mut VisualTestContext, view: &Entity<ExtMarkdown>| {
            set_text(view, &format!("[link link link]({url})"), cx);
            let bounds = view.read_with(cx, |view, cx| view.state.read(cx).bounds());
            cx.simulate_click(bounds.origin + point(px(12.), px(12.)), Modifiers::none());
            cx.run_until_parked();
            cx.opened_url()
        };
        let (view, cx) = show("", cx);
        for url in ["file:///etc/hosts", "javascript:1", "baton://x", "other.md"] {
            assert_eq!(click(url, cx, &view), None, "{url}");
        }
        for url in ["https://a.test/", "mailto:a@b.test"] {
            assert_eq!(click(url, cx, &view).as_deref(), Some(url));
        }
    }

    #[gpui::test]
    fn the_same_text_keeps_the_scroll_and_lines_stay_readable(cx: &mut TestAppContext) {
        let text = (0..300).map(|n| format!("Paragraph {n}\n\n")).collect::<String>();
        let (view, cx) = show(&text, cx);
        cx.simulate_resize(gpui::size(px(1600.), px(600.)));
        cx.run_until_parked();
        let bounds = view.read_with(cx, |view, cx| view.state.read(cx).bounds());
        assert_eq!((bounds.left(), bounds.size.width), (px(420.), px(READING_WIDTH)));

        let top = |view: &ExtMarkdown, cx: &App| {
            let top = view.state.read(cx).list_state().logical_scroll_top();
            (top.item_ix, top.offset_in_item)
        };
        let mut last = view.read_with(cx, top);
        // Over the text and beside it.
        for x in [800., 20.] {
            let event = ScrollEvent {
                position: point(px(x), px(300.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(-500.))),
                ..Default::default()
            };
            cx.simulate_event(event);
            cx.run_until_parked();
            let now = view.read_with(cx, top);
            assert!(now.0 > last.0, "{now:?} after {last:?} at {x}");
            last = now;
        }
        set_text(&view, &text, cx);
        assert_eq!(view.read_with(cx, top), last);
        cx.simulate_resize(gpui::size(px(400.), px(600.)));
        cx.run_until_parked();
        let bounds = view.read_with(cx, |view, cx| view.state.read(cx).bounds());
        assert_eq!((bounds.left(), bounds.size.width), (px(PADDING), px(400. - 2. * PADDING)));
    }
}
