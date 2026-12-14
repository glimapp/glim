use crate::views::reader::contract::{ReaderHost, ReaderView};
use glim_core::outline::Document;
use gpui_kit::{
    component::{ActiveTheme, Disableable, Sizable, button::Button, h_flex, v_flex},
    *,
};
use std::collections::HashSet;

struct OpmlReader {
    memory: glim_core::resources::ResourceLease,
    document_bytes: u64,
    host: ReaderHost,
    document: Document,
    expanded: HashSet<usize>,
    rows: Vec<(usize, usize)>,
    scroll: UniformListScrollHandle,
}
impl OpmlReader {
    fn new(document: Document, host: ReaderHost) -> Self {
        let expanded = document
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| !n.children.is_empty())
            .map(|(i, _)| i)
            .collect();
        let memory = host
            .resources
            .track(0, glim_core::resources::ResourceClass::State);
        let document_bytes = document.heap_bytes();
        let mut reader = Self {
            memory,
            document_bytes,
            host,
            document,
            expanded,
            rows: Vec::new(),
            scroll: UniformListScrollHandle::new(),
        };
        reader.rebuild();
        reader
    }
    fn rebuild(&mut self) {
        self.rows.clear();
        let mut pending = self
            .document
            .roots
            .iter()
            .rev()
            .map(|i| (*i, 0))
            .collect::<Vec<_>>();
        while let Some((index, depth)) = pending.pop() {
            self.rows.push((index, depth));
            if self.expanded.contains(&index) {
                pending.extend(
                    self.document.nodes[index]
                        .children
                        .iter()
                        .rev()
                        .map(|i| (*i, depth + 1)),
                );
            }
        }
        self.memory.resize(
            self.document_bytes
                + (self.rows.capacity() * std::mem::size_of::<(usize, usize)>()) as u64
                + (self.expanded.capacity() * std::mem::size_of::<usize>()) as u64,
        );
    }
}
impl Render for OpmlReader {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let feeds = self
            .document
            .nodes
            .iter()
            .filter(|n| n.feed.is_some())
            .count();
        v_flex()
            .size_full()
            .min_h_0()
            .child(
                h_flex()
                    .gap_3()
                    .p_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.document.title.clone()),
                    )
                    .child(format!(
                        "{}: {}",
                        (self.host.translate)("Subscriptions"),
                        feeds
                    ))
                    .child(
                        Button::new("opml-expand")
                            .small()
                            .label((self.host.translate)("Expand all"))
                            .on_click(cx.listener(|view, _, _, cx| {
                                (view.host.action)("opml", "expand_all", &[]);
                                view.expanded.extend(0..view.document.nodes.len());
                                view.rebuild();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("opml-collapse")
                            .small()
                            .label((self.host.translate)("Collapse all"))
                            .on_click(cx.listener(|view, _, _, cx| {
                                (view.host.action)("opml", "collapse_all", &[]);
                                view.expanded.clear();
                                view.rebuild();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                uniform_list(
                    "opml-outlines",
                    self.rows.len(),
                    cx.processor(|view, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|row| {
                                let (index, depth) = view.rows[row];
                                let node = &view.document.nodes[index];
                                let feed = node.feed.clone();
                                let website = node.website.clone();
                                let group = !node.children.is_empty();
                                let marker = if !group {
                                    "·"
                                } else if view.expanded.contains(&index) {
                                    "▾"
                                } else {
                                    "▸"
                                };
                                h_flex()
                                    .h((view.host.data_font)(cx) * 3. + px(12.))
                                    .text_size((view.host.data_font)(cx))
                                    .w_full()
                                    .min_w_0()
                                    .gap_2()
                                    .px_3()
                                    .border_b_1()
                                    .border_color(cx.theme().border)
                                    .child(div().w(px((depth.min(16) * 16) as f32)).flex_shrink_0())
                                    .child(
                                        Button::new(("opml-toggle", index))
                                            .small()
                                            .label(marker)
                                            .disabled(!group)
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                (view.host.action)("opml", "toggle_node", &[]);
                                                if !view.expanded.remove(&index) {
                                                    view.expanded.insert(index);
                                                }
                                                view.rebuild();
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(div().truncate().child(
                                                if node.title.is_empty() {
                                                    (view.host.translate)("Untitled")
                                                } else {
                                                    node.title.clone()
                                                },
                                            ))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size((view.host.data_font)(cx) * 0.88)
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(node.description.clone()),
                                            ),
                                    )
                                    .children(website.map(|url| {
                                        Button::new(("opml-website", index))
                                            .small()
                                            .label((view.host.translate)("Website"))
                                            .on_click(move |_, _, cx| cx.open_url(&url))
                                    }))
                                    .children(feed.map(|url| {
                                        let copy = url.clone();
                                        h_flex()
                                            .gap_1()
                                            .child(
                                                Button::new(("opml-feed", index))
                                                    .small()
                                                    .label((view.host.translate)("RSS"))
                                                    .on_click(move |_, _, cx| cx.open_url(&url)),
                                            )
                                            .child(
                                                Button::new(("opml-copy", index))
                                                    .small()
                                                    .label((view.host.translate)("Copy feed URL"))
                                                    .on_click(move |_, _, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(copy.clone()),
                                                        )
                                                    }),
                                            )
                                    }))
                                    .into_any_element()
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0(),
            )
    }
}

/// Keeps the entity alive independently of the workspace's tab assembly.
pub struct OutlineSurface(Entity<OpmlReader>);
impl OutlineSurface {
    pub fn new(document: Document, host: ReaderHost, cx: &mut App) -> Self {
        Self(cx.new(|_| OpmlReader::new(document, host)))
    }
}
impl ReaderView for OutlineSurface {
    fn kind(&self) -> &'static str {
        "opml"
    }
    fn render(&mut self, _cx: &mut App) -> AnyElement {
        self.0.clone().into_any_element()
    }
}

impl super::surface::ReaderSurface for OutlineSurface {
    fn zoom(&self, step: i8, _: &Window, cx: &mut App) {
        super::adjust_data_size(step, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{OpmlReader, ReaderHost};
    #[test]
    fn contract_fixture_preserves_order_and_collapse_state() {
        let document = serde_json::from_str(include_str!(
            "../../../../../tests/fixtures/reader-contracts/outline.json"
        ))
        .unwrap();
        let mut reader = OpmlReader::new(
            document,
            ReaderHost {
                data_font: |_| gpui_kit::px(14.),
                translate: str::to_owned,
                action: |_, _, _| {},
                resources: glim_core::resources::ResourcePool::new(0),
            },
        );
        assert_eq!(reader.rows, [(0, 0), (1, 1), (2, 1), (3, 0)]);
        reader.expanded.clear();
        reader.rebuild();
        assert_eq!(reader.rows, [(0, 0), (3, 0)]);
        reader.expanded.insert(0);
        reader.rebuild();
        assert_eq!(reader.rows, [(0, 0), (1, 1), (2, 1), (3, 0)]);
    }
}
