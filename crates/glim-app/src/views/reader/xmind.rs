use crate::views::reader::contract::{ReaderHost, ReaderMetric, ReaderView};
use glim_core::graph::{MindMap, PreparedGraph, Sheet};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Selectable,
        button::{Button, ButtonVariants},
        h_flex, v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use std::{collections::HashSet, sync::Arc};

#[derive(Clone, Copy)]
struct Position {
    index: usize,
    x: f32,
    y: f32,
    depth: usize,
}
struct Layout {
    nodes: Vec<Position>,
    edges: Vec<(Position, Position)>,
    width: f32,
    height: f32,
}
fn layout(sheet: &Sheet, collapsed: &HashSet<usize>) -> Layout {
    fn place(
        index: usize,
        depth: usize,
        cursor: &mut f32,
        sheet: &Sheet,
        collapsed: &HashSet<usize>,
        result: &mut Layout,
        placed: &mut Vec<Position>,
    ) -> Position {
        let start = *cursor;
        let children = if collapsed.contains(&index) {
            &[][..]
        } else {
            &sheet.topics[index].children[..]
        };
        let child_start = placed.len();
        for &child in children {
            let child = place(child, depth + 1, cursor, sheet, collapsed, result, placed);
            placed.push(child);
        }
        let siblings = &placed[child_start..];
        let y = if let (Some(first), Some(last)) = (siblings.first(), siblings.last()) {
            (first.y + last.y) / 2.
        } else {
            *cursor += 128.;
            start
        };
        let position = Position {
            index,
            x: 32. + depth as f32 * 320.,
            y,
            depth,
        };
        result.width = result.width.max(position.x + 272.);
        result.nodes.push(position);
        result
            .edges
            .extend(placed.drain(child_start..).map(|child| (position, child)));
        position
    }
    let mut result = Layout {
        nodes: Vec::new(),
        edges: Vec::new(),
        width: 0.,
        height: 0.,
    };
    let mut cursor = 32.;
    // Child positions for the current parent share one suffix with nested calls.
    let mut placed = Vec::new();
    for &root in &sheet.roots {
        place(
            root,
            0,
            &mut cursor,
            sheet,
            collapsed,
            &mut result,
            &mut placed,
        );
        cursor += 48.;
    }
    result.height = cursor + 32.;
    result
}
enum GraphDocument {
    XMind(MindMap),
    Projection(PreparedGraph),
}
impl std::ops::Deref for GraphDocument {
    type Target = MindMap;
    fn deref(&self) -> &Self::Target {
        match self {
            Self::XMind(document) => document,
            Self::Projection(document) => document,
        }
    }
}

pub struct GraphReader {
    host: ReaderHost,
    memory: glim_core::resources::ResourceLease,
    document_bytes: u64,
    document: GraphDocument,
    embedded: bool,
    pan: Option<(Point<Pixels>, Point<Pixels>)>,
    focus: Option<FocusHandle>,
    sheet: usize,
    selected: usize,
    collapsed: HashSet<usize>,
    layout: Arc<Layout>,
    zoom: f32,
    scroll: ScrollHandle,
}
impl GraphReader {
    pub fn new(document: MindMap, host: ReaderHost) -> Self {
        Self::build(GraphDocument::XMind(document), host)
    }
    fn build(document: GraphDocument, host: ReaderHost) -> Self {
        let selected = document.sheets[0].roots[0];
        let document_bytes = match &document {
            GraphDocument::XMind(document) => document.heap_bytes(),
            GraphDocument::Projection(_) => 0,
        };
        let memory = host
            .resources
            .track(document_bytes, glim_core::resources::ResourceClass::State);
        let mut view = Self {
            host,
            memory,
            document_bytes,
            document,
            embedded: false,
            pan: None,
            focus: None,
            sheet: 0,
            selected,
            collapsed: HashSet::new(),
            layout: Arc::new(Layout {
                nodes: Vec::new(),
                edges: Vec::new(),
                width: 0.,
                height: 0.,
            }),
            zoom: 1.,
            scroll: ScrollHandle::new(),
        };
        view.default_expansion();
        view.rebuild();
        view.center_root();
        view
    }
    pub fn embedded(document: PreparedGraph, host: ReaderHost) -> Self {
        let mut view = Self::build(GraphDocument::Projection(document), host);
        view.embedded = true;
        view
    }
    pub fn reset_view(&mut self, cx: &mut Context<Self>) {
        (self.host.action)("xmind", "reset_view", &[]);
        self.zoom = 1.;
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.center_root();
        cx.notify();
    }
    pub fn fold_all(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        (self.host.action)(
            "xmind",
            "fold_all",
            &[ReaderMetric::Flag("collapsed", collapsed)],
        );
        self.collapsed = if collapsed {
            (0..self.document.sheets[self.sheet].topics.len()).collect()
        } else {
            HashSet::new()
        };
        self.rebuild();
        self.center_root();
        cx.notify();
    }
    pub fn copy_selected(&self, cx: &mut App) {
        (self.host.action)("xmind", "copy_selected", &[]);
        let topic = &self.document.sheets[self.sheet].topics[self.selected];
        cx.write_to_clipboard(ClipboardItem::new_string(if topic.notes.is_empty() {
            topic.title.clone()
        } else {
            topic.notes.clone()
        }));
    }
    fn default_expansion(&mut self) {
        self.collapsed.clear();
        let sheet = &self.document.sheets[self.sheet];
        if sheet.topics.len() <= 80 {
            return;
        }
        let mut pending = sheet.roots.iter().map(|&i| (i, 0)).collect::<Vec<_>>();
        while let Some((index, depth)) = pending.pop() {
            if depth >= 2 {
                self.collapsed.insert(index);
            }
            pending.extend(sheet.topics[index].children.iter().map(|&i| (i, depth + 1)));
        }
    }
    fn rebuild(&mut self) {
        self.layout = Arc::new(layout(&self.document.sheets[self.sheet], &self.collapsed));
        self.memory.resize(
            self.document_bytes
                + (self.layout.nodes.capacity() * std::mem::size_of::<Position>()) as u64
                + (self.layout.edges.capacity() * std::mem::size_of::<(Position, Position)>())
                    as u64
                + (self.collapsed.capacity() * std::mem::size_of::<usize>()) as u64,
        );
    }
    fn center_root(&self) {
        let root = self.document.sheets[self.sheet].roots[0];
        if let Some(position) = self.layout.nodes.iter().find(|p| p.index == root) {
            let height = f32::from(self.scroll.bounds().size.height).max(400.);
            self.scroll.set_offset(point(
                px(0.),
                px(-(position.y * self.zoom - height / 2. + 48. * self.zoom).max(0.)),
            ));
        }
    }
    pub(super) fn zoom_step(&mut self, step: i8, cx: &mut Context<Self>) {
        if step == 0 {
            self.reset_view(cx);
        } else {
            self.change_zoom(f32::from(step) * 0.1, cx);
        }
    }
    pub fn change_zoom(&mut self, delta: f32, cx: &mut Context<Self>) {
        (self.host.action)(
            "xmind",
            "zoom_button",
            &[
                ReaderMetric::Flag("increase", delta > 0.),
                ReaderMetric::Count("zoom_percent", (self.zoom * 100.) as u64),
            ],
        );
        let viewport = self.scroll.bounds().size;
        self.zoom_at(
            self.zoom + delta,
            point(viewport.width / 2., viewport.height / 2.),
            cx,
        );
    }
    fn zoom_at(&mut self, zoom: f32, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        if !zoom.is_finite() {
            return;
        }
        let old = self.zoom;
        self.zoom = zoom.clamp(0.1, 4.);
        let offset = self.scroll.offset();
        let ratio = self.zoom / old;
        self.scroll.set_offset(point(
            ((offset.x - anchor.x) * ratio + anchor.x).min(px(0.)),
            ((offset.y - anchor.y) * ratio + anchor.y).min(px(0.)),
        ));
        cx.notify();
    }
}
impl Render for GraphReader {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let sheet = &self.document.sheets[self.sheet];
        let topic = &sheet.topics[self.selected];
        let zoom = self.zoom;
        let layout = self.layout.clone();
        let color = cx.theme().border;
        let viewport = self.scroll.bounds().size;
        let offset = self.scroll.offset();
        let visible = |p: &Position| {
            viewport.width == px(0.)
                || (p.x * zoom + f32::from(offset.x) < f32::from(viewport.width) + 240.
                    && (p.x + 240.) * zoom + f32::from(offset.x) > -240.
                    && p.y * zoom + f32::from(offset.y) < f32::from(viewport.height) + 100.
                    && (p.y + 96.) * zoom + f32::from(offset.y) > -100.)
        };
        v_flex()
            .track_focus(&focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&focus, cx)
            })
            .on_action(
                cx.listener(|view, _: &gpui_kit::component::input::Copy, _, cx| {
                    view.copy_selected(cx)
                }),
            )
            .relative()
            .size_full()
            .min_h_0()
            .gap_0()
            .child(
                h_flex()
                    .id("xmind-sheets")
                    .gap_2()
                    .p_2()
                    .w_full()
                    .overflow_x_scroll()
                    .children(
                        self.document
                            .sheets
                            .iter()
                            .enumerate()
                            .map(|(index, sheet)| {
                                Button::new(("xmind-sheet", index))
                                    .ghost()
                                    .selected(index == self.sheet)
                                    .label(if sheet.title.is_empty() {
                                        format!("{} {}", (self.host.translate)("Sheet"), index + 1)
                                    } else {
                                        if self.embedded {
                                            (self.host.translate)("Interactive graph")
                                        } else {
                                            sheet.title.clone()
                                        }
                                    })
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        (v.host.action)("xmind", "select_sheet", &[]);
                                        v.sheet = index;
                                        v.selected = v.document.sheets[index].roots[0];
                                        v.default_expansion();
                                        v.rebuild();
                                        v.scroll = ScrollHandle::new();
                                        v.center_root();
                                        cx.notify();
                                    }))
                            }),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(
                        div()
                            .id("xmind-viewport")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_scroll()
                            .track_scroll(&self.scroll)
                            .on_pinch(cx.listener(|view, event: &PinchEvent, _, cx| {
                                let anchor = event.position - view.scroll.bounds().origin;
                                view.pan = None;
                                view.zoom_at(view.zoom * (1. + event.delta), anchor, cx);
                                cx.stop_propagation();
                            }))
                            .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, event: &MouseDownEvent, _, _| {
                                    view.pan = Some((event.position, view.scroll.offset()));
                                }),
                            )
                            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                                if event.pressed_button == Some(MouseButton::Left) {
                                    if let Some((origin, offset)) = view.pan {
                                        view.scroll.set_offset(offset + (event.position - origin));
                                        cx.notify();
                                    }
                                } else {
                                    view.pan = None;
                                }
                            }))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|view, _, _, _| view.pan = None),
                            )
                            .on_mouse_up_out(
                                MouseButton::Left,
                                cx.listener(|view, _, _, _| view.pan = None),
                            )
                            .child(
                                div()
                                    .relative()
                                    .flex_shrink_0()
                                    .w(px(self.layout.width * zoom))
                                    .h(px(self.layout.height * zoom))
                                    .child(
                                        canvas(
                                            |_, _, _| (),
                                            move |bounds, _, window, _| {
                                                for (from, to) in &layout.edges {
                                                    let a = bounds.origin
                                                        + point(
                                                            px((from.x + 240.) * zoom),
                                                            px((from.y + 48.) * zoom),
                                                        );
                                                    let b = bounds.origin
                                                        + point(
                                                            px(to.x * zoom),
                                                            px((to.y + 48.) * zoom),
                                                        );
                                                    let mut path = PathBuilder::stroke(px(1.5));
                                                    path.move_to(a);
                                                    path.cubic_bezier_to(
                                                        b,
                                                        point(a.x + px(40. * zoom), a.y),
                                                        point(b.x - px(40. * zoom), b.y),
                                                    );
                                                    if let Ok(path) = path.build() {
                                                        window.paint_path(path, color);
                                                    }
                                                }
                                            },
                                        )
                                        .absolute()
                                        .size_full(),
                                    )
                                    .children(self.layout.nodes.iter().filter(|p| visible(p)).map(
                                        |p| {
                                            let index = p.index;
                                            let topic = &sheet.topics[index];
                                            let root = p.depth == 0;
                                            v_flex()
                                                .id(("xmind-topic", index))
                                                .role(Role::Button)
                                                .aria_label(if topic.title.is_empty() {
                                                    (self.host.translate)("Untitled topic")
                                                } else {
                                                    topic.title.clone()
                                                })
                                                .absolute()
                                                .left(px(p.x * zoom))
                                                .top(px(p.y * zoom))
                                                .w(px(240. * zoom))
                                                .h(px(96. * zoom))
                                                .p(px(12. * zoom))
                                                .gap_1()
                                                .rounded_lg()
                                                .border_1()
                                                .border_color(if index == self.selected {
                                                    cx.theme().primary
                                                } else {
                                                    cx.theme().border
                                                })
                                                .bg(if root {
                                                    cx.theme().muted
                                                } else {
                                                    cx.theme().background
                                                })
                                                .text_color(cx.theme().foreground)
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |v, _, _, cx| {
                                                    (v.host.action)("xmind", "select_topic", &[]);
                                                    v.selected = index;
                                                    cx.notify();
                                                }))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_h_0()
                                                        .overflow_hidden()
                                                        .text_size(px(if self.embedded {
                                                            12. * zoom
                                                        } else {
                                                            14. * zoom
                                                        }))
                                                        .line_clamp(if self.embedded {
                                                            4
                                                        } else {
                                                            2
                                                        })
                                                        .child(if topic.title.is_empty() {
                                                            (self.host.translate)("Untitled topic")
                                                        } else {
                                                            topic.title.clone()
                                                        }),
                                                )
                                                .when(!topic.children.is_empty(), |node| {
                                                    node.child(
                                                        div()
                                                            .id(("xmind-fold", index))
                                                            .role(Role::Button)
                                                            .aria_label(format!(
                                                                "{}: {}",
                                                                (self.host.translate)(
                                                                    if self
                                                                        .collapsed
                                                                        .contains(&index)
                                                                    {
                                                                        "Expand topic"
                                                                    } else {
                                                                        "Collapse topic"
                                                                    }
                                                                ),
                                                                topic.title
                                                            ))
                                                            .h(px(20. * zoom))
                                                            .flex_shrink_0()
                                                            .text_size(px(12. * zoom))
                                                            .child(format!(
                                                                "{} {}",
                                                                if self.collapsed.contains(&index) {
                                                                    "+"
                                                                } else {
                                                                    "−"
                                                                },
                                                                topic.children.len()
                                                            ))
                                                            .on_click(cx.listener(
                                                                move |v, _, _, cx| {
                                                                    cx.stop_propagation();
                                                                    (v.host.action)(
                                                                        "xmind",
                                                                        "toggle_topic",
                                                                        &[],
                                                                    );
                                                                    if !v.collapsed.remove(&index) {
                                                                        v.collapsed.insert(index);
                                                                    }
                                                                    v.rebuild();
                                                                    cx.notify();
                                                                },
                                                            )),
                                                    )
                                                })
                                        },
                                    )),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("xmind-details")
                            .w(px(260.))
                            .flex_shrink_0()
                            .h_full()
                            .overflow_y_scroll()
                            .border_l_1()
                            .border_color(cx.theme().border)
                            .p_4()
                            .gap_3()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child((self.host.translate)(if self.embedded {
                                        "Node details"
                                    } else {
                                        "Topic details"
                                    })),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .whitespace_normal()
                                    .child(if topic.title.is_empty() {
                                        (self.host.translate)("Untitled topic")
                                    } else {
                                        topic.title.clone()
                                    }),
                            )
                            .when(!topic.labels.is_empty(), |v| {
                                v.child(
                                    div()
                                        .text_sm()
                                        .whitespace_normal()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(topic.labels.join(" · ")),
                                )
                            })
                            .when(!topic.notes.is_empty(), |v| {
                                v.child(
                                    div()
                                        .text_sm()
                                        .whitespace_normal()
                                        .child(topic.notes.clone()),
                                )
                            })
                            .when_some(topic.link.clone(), |v, link| {
                                let safe = url::Url::parse(&link)
                                    .is_ok_and(|u| matches!(u.scheme(), "https" | "http"));
                                v.child(div().text_sm().whitespace_normal().child(link.clone()))
                                    .when(safe, |v| {
                                        v.child(
                                            Button::new("xmind-open-link")
                                                .ghost()
                                                .label((self.host.translate)("Open link"))
                                                .on_click(move |_, _, cx| cx.open_url(&link)),
                                        )
                                    })
                            })
                            .children(sheet.relationships.iter().filter_map(|&(a, b)| {
                                let other = if a == self.selected {
                                    b
                                } else if b == self.selected {
                                    a
                                } else {
                                    return None;
                                };
                                Some(div().text_sm().whitespace_normal().child(format!(
                                    "{}: {}",
                                    (self.host.translate)("Related topic"),
                                    sheet.topics[other].title
                                )))
                            })),
                    ),
            )
            .when(!self.embedded, |view| {
                view.child(super::controls::floating(
                    "xmind-controls",
                    super::controls::ActionBindings::new()
                        .action(
                            "status",
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child((self.host.translate)(if self.embedded {
                                    "Interactive graph"
                                } else {
                                    "Mind map · Read only"
                                })),
                        )
                        .action(
                            "graph-fold",
                            crate::views::icon_button(
                                "xmind-collapse-all",
                                gpui_kit::assets::IconName::FoldVertical,
                                (self.host.translate)("Collapse all"),
                            )
                            .on_click(cx.listener(|v, _, _, cx| {
                                (v.host.action)("xmind", "collapse_all", &[]);
                                v.collapsed =
                                    (0..v.document.sheets[v.sheet].topics.len()).collect();
                                v.rebuild();
                                v.center_root();
                                cx.notify();
                            })),
                        )
                        .action(
                            "graph-expand",
                            crate::views::icon_button(
                                "xmind-expand-all",
                                gpui_kit::assets::IconName::UnfoldVertical,
                                (self.host.translate)("Expand all"),
                            )
                            .on_click(cx.listener(|v, _, _, cx| {
                                (v.host.action)("xmind", "expand_all", &[]);
                                v.collapsed.clear();
                                v.rebuild();
                                v.center_root();
                                cx.notify();
                            })),
                        )
                        .action(
                            "zoom-out",
                            crate::views::icon_button(
                                "xmind-zoom-out",
                                gpui_kit::assets::IconName::ZoomOut,
                                (self.host.translate)("Zoom out"),
                            )
                            .disabled(zoom <= 0.1)
                            .on_click(cx.listener(|v, _, _, cx| v.change_zoom(-0.1, cx))),
                        )
                        .action(
                            "zoom-status",
                            div().text_sm().child(format!("{:.0}%", zoom * 100.)),
                        )
                        .action(
                            "zoom-in",
                            crate::views::icon_button(
                                "xmind-zoom-in",
                                gpui_kit::assets::IconName::ZoomIn,
                                (self.host.translate)("Zoom in"),
                            )
                            .disabled(zoom >= 4.)
                            .on_click(cx.listener(|v, _, _, cx| v.change_zoom(0.1, cx))),
                        )
                        .action(
                            "reset-zoom",
                            crate::views::icon_button(
                                "xmind-reset",
                                gpui_kit::assets::IconName::RotateCcw,
                                (self.host.translate)("Reset view"),
                            )
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.zoom = 1.;
                                v.center_root();
                                cx.notify();
                            })),
                        ),
                    cx,
                ))
            })
    }
}

pub struct GraphSurface(Entity<GraphReader>);
impl GraphSurface {
    pub fn new(document: MindMap, host: ReaderHost, cx: &mut App) -> Self {
        Self(cx.new(|_| GraphReader::new(document, host)))
    }
}
impl ReaderView for GraphSurface {
    fn kind(&self) -> &'static str {
        "xmind"
    }
    fn render(&mut self, _cx: &mut App) -> AnyElement {
        self.0.clone().into_any_element()
    }
}

impl super::surface::ReaderSurface for GraphSurface {
    fn zoom(&self, step: i8, _: &Window, cx: &mut App) {
        self.0.update(cx, |graph, cx| graph.zoom_step(step, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::{MindMap, layout};
    use std::collections::HashSet;
    #[test]
    fn shared_contract_preserves_hierarchy_and_fold_geometry() {
        let document: MindMap = serde_json::from_str(include_str!(
            "../../../../../tests/fixtures/reader-contracts/graph.json"
        ))
        .unwrap();
        let sheet = &document.sheets[0];
        let expanded = layout(sheet, &HashSet::new());
        assert_eq!(
            expanded.nodes.iter().map(|p| p.index).collect::<Vec<_>>(),
            [2, 1, 3, 0]
        );
        assert_eq!(
            expanded
                .edges
                .iter()
                .map(|(parent, child)| (parent.index, child.index))
                .collect::<Vec<_>>(),
            [(1, 2), (0, 1), (0, 3)]
        );
        assert_eq!(
            expanded
                .nodes
                .iter()
                .map(|position| (position.index, position.x, position.y))
                .collect::<Vec<_>>(),
            [
                (2, 672., 32.),
                (1, 352., 32.),
                (3, 352., 160.),
                (0, 32., 96.)
            ]
        );
        assert_eq!((expanded.width, expanded.height), (944., 368.));
        let folded = layout(sheet, &HashSet::from([1]));
        assert_eq!(
            folded.nodes.iter().map(|p| p.index).collect::<Vec<_>>(),
            [1, 3, 0]
        );
        assert_eq!(folded.edges.len(), 2);
        let root = layout(sheet, &HashSet::from([0]));
        assert_eq!(root.nodes.len(), 1);
        assert!(root.edges.is_empty());
        assert_eq!(root.nodes[0].y, 32.);
    }
}
