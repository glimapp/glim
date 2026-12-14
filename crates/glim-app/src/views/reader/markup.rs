use super::{OpenLink, diagrams::DiagramPreview, pictures::Pictures, source::SourceReader};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    base::{TextView, TextViewDefaults, TextViewState, TextViewStyle},
    component::ActiveTheme,
    *,
};
use std::{cell::Cell, collections::HashMap, ops::Range, path::Path, rc::Rc};

pub(super) struct MarkupReader {
    pub source: SourceReader,
    pub(super) task_toggle: Option<super::ToggleTask>,
    pub preview: bool,
    pub html: bool,
    pub(super) browser: Option<Entity<super::native::NativeReader>>,
    pub(super) state: Entity<TextViewState>,
    pub(super) find: Entity<super::find::FindBar>,
    pub scroll: ScrollHandle,
    last_font: Option<Pixels>,
    pending_scroll: Option<ListOffset>,
    pending_scroll_source: Option<String>,
    pub(super) base: url::Url,
    headings: HashMap<String, Range<usize>>,
    pending_anchor: Option<String>,
    preview_text: String,
    initial_preview: Option<String>,
    eager_layout: bool,
    preview_generation: Rc<Cell<usize>>,
    pub(super) format_path: Option<std::path::PathBuf>,
    _subscription: Subscription,
    reveal_pending: Rc<Cell<bool>>,
    pictures: Entity<Pictures>,
    _picture_subscription: Subscription,
    diagrams: Option<Entity<DiagramPreview>>,
    _diagram_subscription: Option<Subscription>,
}
impl MarkupReader {
    pub fn new(
        path: &Path,
        text: &str,
        format: glim_services::documents::presentation::MarkupFormat,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let scroll = ScrollHandle::new();
        use glim_services::documents::presentation::MarkupFormat;
        let html = format == MarkupFormat::Html;
        use glim_services::preferences::PreviewPreference;
        let kind = if html {
            PreviewPreference::Html
        } else {
            PreviewPreference::Markdown
        };
        let blank_markdown = format == MarkupFormat::Markdown && text.trim().is_empty();
        let preview = !blank_markdown && super::preview_enabled(kind, cx);
        let format_path = (format == MarkupFormat::Converted).then(|| path.to_path_buf());
        let projected = format_path
            .as_ref()
            .map(|path| glim_services::text_formats::markdown(path, text));
        let preview_content = projected.as_deref().unwrap_or(text);
        let normalized =
            (!html).then(|| glim_services::markdown_preview::normalize_tables(preview_content));
        let preview_content = normalized.as_deref().unwrap_or(preview_content);
        let eager_layout = eager_preview_layout(preview_content);
        let state = cx.new(|cx| {
            if html {
                TextViewState::html("", cx)
            } else {
                TextViewState::markdown("", cx)
            }
        });
        if !eager_layout {
            state.read(cx).list_state().measure_visible(px(42.));
        }
        let base = url::Url::from_file_path(path).expect("absolute document path");
        let pictures = cx.new(|cx| {
            Pictures::new(
                if html {
                    String::new()
                } else {
                    preview_content.to_owned()
                },
                html,
                base.clone(),
                cx,
            )
        });
        let picture_subscription = cx.observe(&pictures, |_, cx| cx.refresh_windows());
        let reveal_pending = Rc::new(Cell::new(false));
        let subscription = cx.observe(&state, move |_, cx| {
            // Parsing completes asynchronously, including when no anchor is pending.
            // Refresh the reader so its initial loading state cannot remain blank.
            cx.refresh_windows();
        });
        let diagrams = (!html).then(|| cx.new(DiagramPreview::new));
        let diagram_subscription = diagrams.as_ref().map(|diagrams| {
            let state = state.downgrade();
            cx.observe(diagrams, move |_, cx| {
                let _ = state.update(cx, |state, cx| state.invalidate_inline_layout(cx));
                cx.refresh_windows();
            })
        });
        let browser = html.then(|| {
            cx.new(|cx| {
                super::native::NativeReader::html(
                    path.to_path_buf(),
                    Some(text.to_owned()),
                    window,
                    cx,
                )
            })
        });
        let find = cx.new(|cx| {
            super::find::FindBar::new(super::find::Target::Preview(state.clone()), window, cx)
        });
        Self {
            find,
            task_toggle: None,
            browser,
            pictures,
            _picture_subscription: picture_subscription,
            diagrams,
            _diagram_subscription: diagram_subscription,
            _subscription: subscription,
            reveal_pending,
            source: SourceReader::new(
                text,
                glim_core::language_for_path(path),
                false,
                scroll.clone(),
                window,
                cx,
            ),
            state,
            scroll,
            last_font: None,
            pending_scroll: None,
            pending_scroll_source: None,
            preview,
            html,
            base,
            headings: headings(preview_content),
            pending_anchor: None,
            preview_text: text.to_owned(),
            initial_preview: (!html).then(|| preview_content.to_owned()),
            eager_layout,
            preview_generation: Rc::new(Cell::new(0)),
            format_path,
        }
    }
    pub fn refresh_dependencies(&mut self, cx: &mut App) {
        self.pictures
            .update(cx, |pictures, cx| pictures.refresh_local_images(cx));
    }
    pub fn inherit_preview_scroll(&mut self, old: &Self, cx: &App) {
        self.pending_scroll = Some(old.state.read(cx).list_state().logical_scroll_top());
    }
    pub fn sync_preview(&mut self, cx: &mut App) {
        let text = self.source.edit.editor().read(cx).value().to_string();
        if text == self.preview_text {
            return;
        }
        self.preview_text.clone_from(&text);
        self.initial_preview = None;
        self.preview_generation
            .set(self.preview_generation.get().wrapping_add(1));
        if let Some(browser) = &self.browser {
            browser.update(cx, |browser, cx| browser.update_html(text, cx));
            return;
        }
        let text = self
            .format_path
            .as_ref()
            .map(|path| glim_services::text_formats::markdown(path, &text))
            .unwrap_or(text);
        let text = if self.html {
            text
        } else {
            glim_services::markdown_preview::normalize_tables(&text).into_owned()
        };
        self.pending_scroll
            .get_or_insert_with(|| self.state.read(cx).list_state().logical_scroll_top());
        self.pending_scroll_source = Some(text.clone());
        self.headings = headings(&text);
        let eager_layout = eager_preview_layout(&text);
        if eager_layout != self.eager_layout {
            let list = self.state.read(cx).list_state().clone();
            if eager_layout {
                list.measure_all();
            } else {
                list.measure_visible(px(42.));
            }
            self.eager_layout = eager_layout;
        }
        self.state.update(cx, |s, cx| s.set_text(&text, cx));
        self.pictures.update(cx, |pictures, cx| {
            pictures.load(text.clone(), self.html, cx)
        });
        if let Some(diagrams) = &self.diagrams {
            diagrams.update(cx, |diagrams, cx| diagrams.reset(cx));
        }
    }
    pub fn toggle_task(
        &mut self,
        range: Range<usize>,
        checked: bool,
        revision: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if self.html
            || self.format_path.is_some()
            || !self.preview
            || revision != self.preview_generation.get()
            || !self
                .source
                .edit
                .editor()
                .read(cx)
                .context_menu_capabilities()
                .is_editable()
        {
            return false;
        }
        let text = self.source.edit.editor().read(cx).value().to_string();
        if text != self.preview_text {
            self.sync_preview(cx);
            return false;
        }
        let (projected, omitted) =
            glim_services::markdown_preview::normalize_tables_with_mapping(&text);
        if self.state.read(cx).rendered_text().source() != projected.as_ref() {
            return false;
        }
        let mut offset = range.start;
        for gap in omitted {
            if gap.start <= offset {
                offset += gap.len();
            } else {
                break;
            }
        }
        let Some(marker) = task_marker(&text, offset) else {
            return false;
        };
        if !matches!(text.as_bytes()[marker], b' ' | b'x' | b'X')
            || (text.as_bytes()[marker] != b' ') == checked
        {
            return false;
        }
        let utf16 = text[..marker].encode_utf16().count();
        self.source.edit.editor().update(cx, |editor, cx| {
            let selection = editor.selected_range();
            let scroll = editor.scroll_offset();
            editor.unmark_text(window, cx);
            editor.replace_text_in_range(
                Some(utf16..utf16 + 1),
                if checked { "x" } else { " " },
                window,
                cx,
            );
            editor.unmark_text(window, cx);
            editor.set_selected_range(selection, cx);
            editor.set_scroll_offset(scroll, cx);
        });
        self.pending_scroll = Some(self.state.read(cx).list_state().logical_scroll_top());
        self.sync_preview(cx);
        true
    }

    pub fn reveal(&mut self, anchor: &str, cx: &mut App) {
        if let Some(browser) = &self.browser {
            browser.update(cx, |browser, _| browser.reveal_html_anchor(anchor));
            return;
        }
        self.pending_scroll = None;
        self.pending_anchor = Some(anchor.to_owned());
        self.reveal_pending.set(true);
    }
    pub fn set_images_active(&self, active: bool, cx: &mut App) {
        if let Some(browser) = &self.browser {
            if active {
                browser.update(cx, |browser, cx| browser.open(cx));
            } else {
                browser.update(cx, |browser, _| browser.hide());
            }
        }
        self.pictures
            .update(cx, |pictures, cx| pictures.set_active(active, cx));
        if let Some(diagrams) = &self.diagrams {
            diagrams.update(cx, |diagrams, cx| diagrams.set_active(active, cx));
        }
    }
    pub fn render(&mut self, open: OpenLink, cx: &mut App) -> AnyElement {
        self.set_images_active(self.preview, cx);
        if !self.preview {
            return self.source.render(cx);
        }
        if let Some(browser) = &self.browser {
            browser.update(cx, |browser, _| browser.set_html_open(open));
            return browser.clone().into_any_element();
        }
        if let Some(text) = self.initial_preview.take() {
            let state = self.state.downgrade();
            let generation = self.preview_generation.clone();
            let revision = generation.get();
            // First configure the Markdown plugins in this frame, then enqueue
            // the text once. Do not parse once without plugins and again with them.
            cx.defer(move |cx| {
                if generation.get() == revision {
                    let _ = state.update(cx, |state, cx| state.set_text(&text, cx));
                }
            });
        }
        let font = crate::app::font_sizes::Size::Document.pixels(cx);
        if let Some(old) = self.last_font.replace(font)
            && old != font
            && self.pending_anchor.is_none()
        {
            let offset = self
                .pending_scroll
                .get_or_insert_with(|| self.state.read(cx).list_state().logical_scroll_top());
            offset.offset_in_item = offset.offset_in_item * (font / old);
        }
        let preview_ready = self
            .pending_scroll_source
            .as_ref()
            .is_none_or(|expected| self.state.read(cx).rendered_text().source() == expected);
        if self
            .pending_anchor
            .as_ref()
            .is_some_and(|a| !self.headings.contains_key(a))
        {
            self.pending_anchor = None;
            self.reveal_pending.set(false);
        }
        if let Some(anchor) = &self.pending_anchor
            && preview_ready
        {
            let range = self.headings.get(anchor).and_then(|r| {
                self.state
                    .read(cx)
                    .rendered_text()
                    .range_for_source(r.clone())
            });
            if let Some(range) = range {
                self.state.update(cx, |s, cx| {
                    let _ = s.reveal_range(range, cx);
                });
                self.pending_anchor = None;
                self.reveal_pending.set(false);
            }
        }
        let list = self.state.read(cx).list_state().clone();
        if !self.state.read(cx).rendered_text().source().is_empty()
            && preview_ready
            && let Some(offset) = self.pending_scroll.take()
        {
            self.pending_scroll_source = None;
            let list = list.clone();
            let generation = self.preview_generation.clone();
            let revision = generation.get();
            // Apply after the newly parsed document has reset its block list.
            cx.defer(move |cx| {
                if generation.get() == revision && list.item_count() > 0 {
                    list.scroll_to(ListOffset {
                        item_ix: offset.item_ix.min(list.item_count() - 1),
                        offset_in_item: offset.offset_in_item,
                    });
                    cx.refresh_windows();
                }
            });
        }

        if preview_ready {
            self.pending_scroll_source = None;
        }
        self.source.minimap.update(cx, |map, cx| {
            map.set_preview_list(list.clone(), cx);
            map.set_preview(true, cx);
        });
        let image_base = self.base.clone();
        let pictures = self.pictures.read(cx).sources.clone();
        let requested_images = self.pictures.read(cx).requested.clone();
        let animations = self.pictures.read(cx).animations.clone();
        let stills = self.pictures.read(cx).stills.clone();
        let dark = cx.theme().is_dark();
        let link_base = self.base.clone();
        let minimap = self.source.minimap.downgrade();
        list.set_scroll_handler(move |_, _, cx| {
            let _ = minimap.update(cx, |_, cx| cx.notify());
        });
        // Cache exact block heights up front within the eager-layout budget;
        // painting stays virtual so wheel events only rebuild nearby blocks.
        let style = TextViewDefaults::global(cx)
            .style()
            .cloned()
            .unwrap_or_else(|| TextViewStyle::from_theme(&gpui_kit::base::Theme::global(cx)));
        // Fenced code otherwise uses the fixed theme mono size, even when
        // headings, inline code and tables reflow with the document.
        let code = style.code_block().clone().text_size(font * 0.875);
        let mut table_style = style.table().clone();
        table_style.overflow.x = Some(Overflow::Scroll);
        let text_view = TextView::new(&self.state)
            .text_size(font)
            .style(
                style
                    .with_code_block(code)
                    .with_table(table_style)
                    .with_scroll_top_padding(px(16.))
                    .with_scroll_bottom_padding(px(64.)),
            )
            .scrollable(true)
            .size_full()
            // Keep document padding inside the viewport so the component's
            // absolute scrollbar stays at the reading area's outer edge.
            .px_6()
            .py_0()
            .pr(px(crate::views::minimap::MINIMAP_WIDTH + 26.));
        let text_view = if let Some(diagrams) = &self.diagrams {
            text_view.markdown_extensions(super::diagrams::with_alerts(
                diagrams.read(cx).extensions.clone(),
                self.base.clone(),
                open.clone(),
            ))
        } else {
            text_view
        };
        let text_view = if !self.html && self.format_path.is_none() {
            if let Some(toggle) = self.task_toggle.clone() {
                let editor = self.source.edit.editor().entity_id();
                let revision = self.preview_generation.get();
                text_view.on_task_toggle(move |range, checked, window, cx| {
                    toggle(editor, range, checked, revision, window, cx);
                })
            } else {
                text_view
            }
        } else {
            text_view
        };
        let body = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .child(super::controls::ToolbarTrailingInset(px(
                crate::views::minimap::MINIMAP_WIDTH,
            )))
            .child(
                div()
                    .id(("markdown-scroll", self.state.entity_id()))
                    .size_full()
                    .child(
                        text_view
                            .on_image_click(super::image_detail::show)
                            .image_source(move |uri| {
                                let selected = pictures
                                    .get(uri.as_ref())
                                    .and_then(|p| {
                                        if dark {
                                            p.dark.as_deref()
                                        } else {
                                            p.light.as_deref()
                                        }
                                    })
                                    .unwrap_or(uri.as_ref());
                                match image_base.join(selected) {
                                    Ok(url)
                                        if matches!(url.scheme(), "file" | "http" | "https")
                                            && url
                                                .path()
                                                .to_ascii_lowercase()
                                                .ends_with(".gif") =>
                                    {
                                        // Stay pending until background parsing has registered
                                        // the player; never start GPUI's whole-GIF loader.
                                        let animation = animations.get(url.as_str()).cloned();
                                        let requested = requested_images.clone();
                                        let key = url.to_string();
                                        ImageSource::from(move |_: &mut Window, cx: &mut App| {
                                            requested.lock().unwrap().insert(key.clone());
                                            animation.as_ref().and_then(|view| {
                                                view.update(cx, |view, cx| {
                                                    view.set_active(true, cx);
                                                    view.image()
                                                })
                                            })
                                        })
                                    }
                                    Ok(url)
                                        if matches!(url.scheme(), "file" | "http" | "https") =>
                                    {
                                        let image = stills.get(url.as_str()).cloned();
                                        let requested = requested_images.clone();
                                        let key = url.to_string();
                                        ImageSource::from(move |_: &mut Window, cx: &mut App| {
                                            requested.lock().unwrap().insert(key.clone());
                                            image.as_ref().and_then(|image| {
                                                image.update(cx, |image, cx| {
                                                    image.set_active(true, cx);
                                                    image.image()
                                                })
                                            })
                                        })
                                    }
                                    Ok(url) => SharedUri::from(url.to_string()).into(),
                                    Err(_) => SharedUri::from(selected.to_owned()).into(),
                                }
                            })
                            .on_link_click(move |href, _, window, cx| {
                                follow_link(&link_base, &open, href, window, cx);
                            }),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(12.))
                    .w(px(crate::views::minimap::MINIMAP_WIDTH))
                    .child(self.source.minimap.clone()),
            )
            .when(
                !self.preview_text.trim().is_empty()
                    && self.state.read(cx).rendered_text().source().is_empty(),
                |view| {
                    view.child(
                        div()
                            .absolute()
                            .inset_0()
                            .bg(cx.theme().background)
                            .child(super::preview_loading(cx)),
                    )
                },
            );
        let content = super::pictures::PictureViewport {
            owner: self.pictures.clone(),
            content: gpui_kit::component::v_flex()
                .size_full()
                .min_h_0()
                .relative()
                .child(div().flex_1().min_h_0().w_full().child(body))
                .into_any_element(),
        }
        .into_any_element();
        super::find::wrap(
            content,
            &self.find,
            crate::views::minimap::MINIMAP_WIDTH + 12.,
        )
    }
}
pub(super) fn follow_link(
    base: &url::Url,
    open: &OpenLink,
    href: &str,
    window: &mut Window,
    cx: &mut App,
) {
    if let Ok(url) = base.join(href) {
        glim_services::telemetry::reader_feature(
            "markdown",
            "follow_link",
            [(
                "destination",
                glim_services::telemetry::text(match url.scheme() {
                    "file" => "local",
                    "http" | "https" => "web",
                    "mailto" => "email",
                    _ => "other",
                }),
            )],
        );
        match url.scheme() {
            "file" => {
                if let Ok(path) = url.to_file_path() {
                    open(path, url.fragment().map(decode_fragment), window, cx);
                }
            }
            "http" | "https" | "mailto" => cx.open_url(url.as_str()),
            _ => {}
        }
    }
}
fn eager_preview_layout(text: &str) -> bool {
    use glim_services::limits::{MARKUP_EAGER_LAYOUT_BYTES, MARKUP_EAGER_LAYOUT_LINES};
    text.len() <= MARKUP_EAGER_LAYOUT_BYTES
        && text.lines().take(MARKUP_EAGER_LAYOUT_LINES + 1).count() <= MARKUP_EAGER_LAYOUT_LINES
}

// The mdast list-item span starts at its bullet, so matching the marker here
// cannot toggle examples in code blocks or similarly worded tasks elsewhere.
fn task_marker(text: &str, start: usize) -> Option<usize> {
    let line = text.get(start..)?.split(['\r', '\n']).next()?;
    let bytes = line.as_bytes();
    let mut index = match bytes.first()? {
        b'-' | b'+' | b'*' => 1,
        b'0'..=b'9' => {
            let digits = bytes
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if digits > 9 || !matches!(bytes.get(digits)?, b'.' | b')') {
                return None;
            }
            digits + 1
        }
        _ => return None,
    };
    let space = index;
    while matches!(bytes.get(index), Some(b' ' | b'\t')) {
        index += 1;
    }
    if index == space
        || bytes.get(index) != Some(&b'[')
        || !matches!(bytes.get(index + 1), Some(b' ' | b'x' | b'X'))
        || bytes.get(index + 2) != Some(&b']')
        || bytes
            .get(index + 3)
            .is_some_and(|byte| !byte.is_ascii_whitespace())
    {
        return None;
    }
    Some(start + index + 1)
}

fn decode_fragment(value: &str) -> String {
    let mut bytes = Vec::new();
    let mut i = 0;
    while i < value.len() {
        if value.as_bytes()[i] == b'%'
            && let Some(code) = value.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(code, 16)
        {
            bytes.push(byte);
            i += 3;
        } else {
            bytes.push(value.as_bytes()[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
fn headings(text: &str) -> HashMap<String, Range<usize>> {
    let mut out = HashMap::new();
    let mut counts = HashMap::<String, usize>::new();
    let mut offset = 0;
    let mut fence = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fence = !fence;
        }
        if !fence && trimmed.starts_with('#') {
            let title = trimmed
                .trim_start_matches('#')
                .trim()
                .trim_end_matches('#')
                .trim();
            let slug = title
                .to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric() || c.is_whitespace() || matches!(c, '-' | '_'))
                .map(|c| if c.is_whitespace() { '-' } else { c })
                .collect::<String>();
            let count = counts.entry(slug.clone()).or_default();
            let key = if *count == 0 {
                slug
            } else {
                format!("{slug}-{count}")
            };
            *count += 1;
            out.insert(key, offset..offset + line.trim_end().len());
        }
        offset += line.len();
    }
    out
}
#[cfg(test)]
mod tests {
    use super::{decode_fragment, headings};
    use gpui_kit::{
        AppContext, Context, IntoElement, ListAlignment, ListState, Render, ScrollDelta,
        ScrollWheelEvent, Styled, TestAppContext, VisualTestContext, Window, div, list, point, px,
        size,
    };

    #[gpui_kit::test]
    fn scrollbar_drag_then_wheel_uses_the_dragged_position(cx: &mut TestAppContext) {
        use gpui_kit::{
            Entity, ParentElement,
            component::text::{TextView, TextViewState},
        };
        struct ScrollExtentTestRoot {
            text_view: Entity<TextViewState>,
        }
        impl Render for ScrollExtentTestRoot {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w(px(400.))
                    .h(px(200.))
                    .overflow_hidden()
                    .child(TextView::new(&self.text_view).scrollable(true))
            }
        }
        let document = (0..80)
            .map(|i| format!("Block {i}: {}", "lorem ipsum dolor ".repeat(20)))
            .collect::<Vec<_>>()
            .join("\n\n");
        cx.update(gpui_kit::init);
        let (root, cx) = cx.add_window_view(|_, cx| ScrollExtentTestRoot {
            text_view: cx.new(|cx| TextViewState::markdown(&document, cx)),
        });
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        draw(cx);
        let list = root.read_with(cx, |root, cx| root.text_view.read(cx).list_state().clone());
        let max = list.max_offset_for_scrollbar().y;
        assert!(max > px(1000.));
        for (offset, delta) in [(-max, px(40.)), (px(0.), px(-40.))] {
            cx.update(|window, cx| {
                list.scrollbar_drag_started();
                list.set_offset_from_scrollbar(point(px(0.), offset));
                list.scrollbar_drag_ended();
                window.dispatch_event(
                    gpui_kit::PlatformInput::ScrollWheel(gpui_kit::ScrollWheelEvent {
                        position: point(px(100.), px(100.)),
                        delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), delta)),
                        ..Default::default()
                    }),
                    cx,
                );
            });
            draw(cx);
            assert!(
                (list.scroll_px_offset_for_scrollbar().y - (offset + delta)).abs() < px(2.),
                "wheel after drag: {:?}, expected {:?}",
                list.scroll_px_offset_for_scrollbar().y,
                offset + delta
            );
        }
    }

    #[gpui_kit::test]
    fn visible_preview_scrolls_both_ways_after_drag(cx: &mut TestAppContext) {
        let cx = cx.add_empty_window();
        let state = ListState::new(10_000, ListAlignment::Top, px(100.));
        state.measure_visible(px(42.));

        struct TestView(ListState);
        impl Render for TestView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                list(self.0.clone(), |ix, _, _| {
                    div()
                        .h(px(if ix % 7 == 0 { 700. } else { 50. }))
                        .w_full()
                        .into_any_element()
                })
                .size_full()
            }
        }
        let view = cx.update(|_, cx| cx.new(|_| TestView(state.clone())));
        for width in [100., 200.] {
            let draw = |cx: &mut VisualTestContext| {
                cx.draw(point(px(0.), px(0.)), size(px(width), px(200.)), |_, _| {
                    view.clone().into_any_element()
                });
            };
            draw(cx);
            assert!(state.max_offset_for_scrollbar().y > px(400_000.));
            state.scrollbar_drag_started();
            state.set_offset_from_scrollbar(point(px(0.), -state.max_offset_for_scrollbar().y));
            draw(cx);
            state.scrollbar_drag_ended();
            let bottom = state.logical_scroll_top();
            cx.simulate_event(ScrollWheelEvent {
                position: point(px(50.), px(50.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(100.))),
                ..Default::default()
            });
            draw(cx);
            let above = state.logical_scroll_top();
            assert!(
                above.item_ix < bottom.item_ix
                    || (above.item_ix == bottom.item_ix
                        && above.offset_in_item < bottom.offset_in_item)
            );
            assert!(
                above.item_ix > 9_000,
                "upward wheel must not jump across unmeasured blocks"
            );

            state.scrollbar_drag_started();
            state.set_offset_from_scrollbar(point(px(0.), px(0.)));
            draw(cx);
            state.scrollbar_drag_ended();
            cx.simulate_event(ScrollWheelEvent {
                position: point(px(50.), px(50.)),
                delta: ScrollDelta::Pixels(point(px(0.), -px(100.))),
                ..Default::default()
            });
            draw(cx);
            let below = state.logical_scroll_top();
            assert!(below.item_ix > 0 || below.offset_in_item > px(0.));
        }
    }

    #[test]
    fn anchors_handle_unicode_duplicate_titles_and_fences() {
        let text = "# 中文 标题\n# 中文 标题\n```\n# ignore\n```\n";
        let map = headings(text);
        assert_eq!(&text[map["中文-标题"].clone()], "# 中文 标题");
        assert!(map.contains_key("中文-标题-1"));
        assert!(!map.contains_key("ignore"));
        assert_eq!(decode_fragment("%E4%B8%AD%E6%96%87"), "中文");
    }
}
