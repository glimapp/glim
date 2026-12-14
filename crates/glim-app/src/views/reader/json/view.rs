use crate::views::reader::contract::{ReaderHost, ReaderMetric};
use glim_core::{
    resources::{WorkingPressure, WorkingReservation},
    structured::Tree,
};
use gpui_kit::{
    assets::IconName,
    base::InteractiveElementExt as _,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};

const TOOLBAR_SPACER_ROWS: usize = 2;

#[derive(Clone, Copy)]
struct Row {
    index: usize,
    depth: u32,
    array_item: bool,
}

pub(super) struct JsonView {
    host: ReaderHost,
    show_detail: fn(String, String, &mut Window, &mut App),
    auto_expand_children: usize,
    pub(super) initialized: bool,
    resume_scroll: Option<Point<Pixels>>,
    nodes: Tree,
    expanded: Vec<u8>,
    rows: Vec<Row>,
    pending: Vec<Row>,
    last_font: Option<Pixels>,
    scroll: UniformListScrollHandle,
    memory: Option<WorkingReservation>,
    fold_memory: Option<WorkingReservation>,
}
impl JsonView {
    pub fn new(
        host: ReaderHost,
        auto_expand_children: usize,
        show_detail: fn(String, String, &mut Window, &mut App),
    ) -> Self {
        Self {
            host,
            show_detail,
            auto_expand_children,
            fold_memory: None,
            initialized: false,
            resume_scroll: None,
            nodes: Tree::default(),
            expanded: Vec::new(),
            rows: Vec::new(),
            pending: Vec::new(),
            last_font: None,
            scroll: UniformListScrollHandle::new(),
            memory: None,
        }
    }
    pub fn publish(
        &mut self,
        nodes: Tree,
        preserve_expansion: bool,
    ) -> Result<(), WorkingPressure> {
        let reset_folds = !preserve_expansion || self.expanded.len() != nodes.len();
        let folds = if reset_folds {
            let bytes = nodes.len() as u64;
            let memory = self.host.resources.reserve_working(bytes, bytes)?;
            Some((vec![0_u8; nodes.len()], memory))
        } else {
            None
        };
        // TreeBuilder links each node to at most one earlier parent, so both
        // traversal storage and visible rows are bounded by the node count.
        let bytes = (2 * nodes.len() * size_of::<Row>()) as u64;
        let memory = self.host.resources.reserve_working(bytes, bytes)?;
        let rows = Vec::with_capacity(nodes.len());
        let pending = Vec::with_capacity(nodes.len());
        self.nodes = nodes;
        self.rows = rows;
        self.pending = pending;
        self.memory = Some(memory);
        if let Some((expanded, memory)) = folds {
            self.expanded = expanded;
            self.fold_memory = Some(memory);
            if let Some(root) = self.nodes.first() {
                self.expanded[0] = 1;
                if root.children.len() <= self.auto_expand_children {
                    for &child in &root.children {
                        if self.nodes[child].children.len() <= self.auto_expand_children {
                            self.expanded[child] = 1;
                        }
                    }
                }
            }
        }
        self.initialized = true;
        self.scroll = UniformListScrollHandle::new();
        self.rebuild();
        if let Some(offset) = self.resume_scroll.take() {
            self.scroll.0.borrow().base_handle.set_offset(offset);
        }
        Ok(())
    }
    pub fn clear(&mut self, reset: bool) {
        self.nodes = Tree::default();
        self.rows = Vec::new();
        self.pending = Vec::new();
        self.memory = None;
        if reset {
            self.initialized = false;
            self.resume_scroll = None;
            self.expanded = Vec::new();
            self.fold_memory = None;
        }
    }
    pub fn suspend(&mut self, remember_scroll: bool) {
        if remember_scroll {
            self.resume_scroll = Some(self.scroll.0.borrow().base_handle.offset());
        }
        self.clear(false);
    }
    pub fn can_fold(&self) -> bool {
        self.nodes
            .first()
            .is_some_and(|root| !root.children.is_empty())
    }
    pub fn fold_all(&mut self, expanded: bool, cx: &mut Context<Self>) {
        if !self.can_fold() {
            return;
        }
        self.expanded.fill(u8::from(expanded));
        self.expanded[0] = 1;
        self.rebuild();
        if !expanded {
            self.scroll
                .0
                .borrow()
                .base_handle
                .set_offset(Point::default());
        }
        (self.host.action)(
            "data_tree",
            "fold_all",
            &[ReaderMetric::Flag("expanded", expanded)],
        );
        cx.notify();
    }
    fn rebuild(&mut self) {
        self.rows.clear();
        self.pending.clear();
        if !self.nodes.is_empty() {
            self.pending.push(Row {
                index: 0,
                depth: 0,
                array_item: false,
            });
        }
        while let Some(row @ Row { index, depth, .. }) = self.pending.pop() {
            self.rows.push(row);
            if self.expanded[index] != 0 {
                let node = &self.nodes[index];
                self.pending
                    .extend(node.children.iter().rev().map(|&index| Row {
                        index,
                        depth: depth + 1,
                        array_item: node.kind == "array",
                    }));
            }
        }
    }
    fn render_row(&self, row: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let Row {
            index,
            depth,
            array_item,
        } = self.rows[row];
        let node = &self.nodes[index];
        let expandable = !node.children.is_empty();
        let expanded = self.expanded[index] != 0;
        let theme = cx.theme();
        let syntax = &theme.highlight_theme;
        let key_color = if array_item {
            theme.muted_foreground
        } else {
            syntax
                .style("property")
                .and_then(|style| style.color)
                .unwrap_or(theme.foreground)
        };
        let color = match node.kind {
            "object" | "array" => theme.muted_foreground,
            kind => syntax
                .style(if kind == "null" { "constant" } else { kind })
                .and_then(|style| style.color)
                .unwrap_or(theme.foreground),
        };
        let mut key = if node.key.is_empty()
            || node.key.trim() != node.key
            || node.key.chars().any(char::is_control)
        {
            format!("{:?}", node.key)
        } else {
            node.key.clone()
        };
        if node.key.len() < node.full_key.len() {
            key.push('…');
        }
        let guide = theme.border.opacity(0.6);
        let fold_label = (self.host.translate)(if expanded { "Collapse" } else { "Expand" });
        div()
            .id(("json-node", index))
            .flex()
            .items_center()
            .h((self.host.data_font)(cx) + px(12.))
            .font_family(theme.mono_font_family.clone())
            .hover(|row| row.bg(theme.list_hover))
            .pl_3()
            .pr_3()
            .text_size((self.host.data_font)(cx))
            .child(
                div()
                    .flex()
                    .h_full()
                    .max_w(relative(0.32))
                    .overflow_hidden()
                    .children((0..depth.min(16)).map(|_| {
                        div()
                            .w(px(14.))
                            .flex_shrink_0()
                            .child(div().ml(px(10.)).h_full().w(px(1.)).bg(guide))
                    })),
            )
            .child(div().w(px(22.)).flex_shrink_0().when(expandable, |slot| {
                slot.child(
                    Button::new(("toggle-json-node", index))
                        .small()
                        .ghost()
                        .w(px(22.))
                        .h(px(22.))
                        .icon(
                            Icon::new(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px(13.)),
                        )
                        .tooltip(fold_label.clone())
                        .accessibility_label(fold_label)
                        .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                            if event.click_count() > 1 {
                                return;
                            }
                            view.expanded[index] ^= 1;
                            (view.host.action)(
                                "data_tree",
                                "toggle_node",
                                &[ReaderMetric::Flag("expanded", view.expanded[index] != 0)],
                            );
                            view.rebuild();
                            cx.notify();
                        })),
                )
            }))
            .when(depth != 0, |row| {
                row.child(
                    div()
                        .max_w(relative(0.45))
                        .truncate()
                        .text_color(key_color)
                        .child(key),
                )
                .when(!array_item, |row| {
                    row.child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme.muted_foreground)
                            .child(":"),
                    )
                })
            })
            .child(
                div()
                    .when(depth != 0, |value| value.ml_2())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(color)
                    .child(node.value.clone()),
            )
            .on_double_click(cx.listener(move |view, _, window, cx| {
                let Some(node) = view.nodes.get(index) else {
                    return;
                };
                let Some(text) = (match (&node.full_value, depth) {
                    (Some(value), 0) => Some(value.clone()),
                    (Some(value), _) => Some(format!("{}\n\n{value}", node.full_key)),
                    (None, 0) => None,
                    (None, _) => Some(node.full_key.clone()),
                }) else {
                    return;
                };
                (view.host.action)("data_tree", "value_detail", &[]);
                (view.show_detail)((view.host.translate)("JSON value"), text, window, cx);
            }))
    }
}
impl Render for JsonView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let font = (self.host.data_font)(cx);
        if let Some(old) = self.last_font.replace(font)
            && old != font
        {
            let scroll = self.scroll.0.borrow().base_handle.clone();
            scroll.set_offset(scroll.offset() * ((font + px(12.)) / (old + px(12.))));
        }
        let items = if self.rows.is_empty() {
            0
        } else {
            self.rows.len() + TOOLBAR_SPACER_ROWS
        };
        v_flex().size_full().min_h_0().child(
            uniform_list(
                "json-tree",
                items,
                cx.processor(|v, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|row| {
                            if row < v.rows.len() {
                                v.render_row(row, cx).into_any_element()
                            } else {
                                div().h((v.host.data_font)(cx) + px(12.)).into_any_element()
                            }
                        })
                        .collect()
                }),
            )
            .track_scroll(&self.scroll)
            .pt_2()
            .flex_1()
            .min_h_0()
            .w_full(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{JsonView, ReaderHost};
    use glim_core::{resources::ResourcePool, structured::TreeBuilder};

    #[test]
    fn suspension_releases_projection_and_preserves_fold_state() {
        let pool = ResourcePool::with_budgets(0, 8192);
        let host = ReaderHost {
            data_font: |_| gpui_kit::px(14.),
            resources: pool.clone(),
            translate: str::to_owned,
            action: |_, _, _| {},
        };
        let mut view = JsonView::new(host, 8, |_, _, _, _| {});
        let mut nodes = TreeBuilder::new(&pool);
        nodes
            .push("$", "$", "object", None, "object", None)
            .unwrap();
        nodes
            .push("group", "group", "array", None, "array", Some(0))
            .unwrap();
        nodes
            .push("[0]", "[0]", "1", Some("1"), "number", Some(1))
            .unwrap();
        view.publish(nodes.finish(), false).unwrap();
        assert_eq!(view.rows.len(), 3);
        assert!(pool.snapshot().working_bytes > 0);
        view.suspend(true);
        assert!(view.nodes.is_empty() && view.rows.is_empty());
        assert_eq!(&view.expanded[..2], &[1, 1]);
        assert!(view.initialized);
        assert_eq!(pool.snapshot().working_bytes, 3);
        drop(view);
        assert_eq!(pool.snapshot().working_bytes, 0);
    }
}
