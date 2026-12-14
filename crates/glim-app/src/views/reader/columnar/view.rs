//! Retained Parquet / Arrow / Feather presentation consumes prepared cells and emits query requests.
use super::super::source::ReadOnlyText;
use crate::views::reader::contract::ReaderHost;
use glim_core::{
    resources::TextRows,
    table::{ColumnarPage, ColumnarSchema},
};
use gpui_kit::base::Selectable;
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
        h_flex,
        input::{InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        table::{Column, DataTable, TableDelegate, TableEvent, TableSelection, TableState},
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use std::{ops::Range, sync::Arc};

#[derive(Clone, Copy)]
pub(super) struct Policy {
    pub page_rows: usize,
    pub column_window: usize,
    pub text_page_bytes: usize,
}

#[derive(Clone, Debug)]
pub(super) enum Navigation {
    First,
    Previous,
    Next,
    Last,
    Jump(usize),
}

#[derive(Clone, Debug)]
pub(super) enum Request {
    SearchChanged(String),
    SearchColumn(Option<usize>),
    ToggleColumn(usize),
    SelectAllColumns,
    Refresh,
    Columns(usize),
    Navigate(Navigation),
    Retry,
    Detail {
        row: usize,
        row_index: u64,
        column_slot: usize,
        offset: usize,
    },
    CloseDetail,
    Copy(String),
}

#[derive(Default)]
pub(super) struct Status {
    pub selected_columns: Vec<usize>,
    pub search_column: Option<usize>,
    pub page: usize,
    pub total: Option<u64>,
    pub more: bool,
    pub error: Option<String>,
    pub count_error: bool,
    pub busy: bool,
}

pub(super) struct Detail {
    pub row: usize,
    pub row_index: u64,
    pub column_slot: usize,
    pub column_name: String,
    pub offset: usize,
    pub state: DetailState,
}

pub(super) enum DetailState {
    Loading,
    Ready {
        content: Entity<ReadOnlyText>,
        more: bool,
    },
    Failed(String),
}

struct Grid {
    font: Pixels,
    owner: WeakEntity<ColumnarView>,
    columns: Vec<String>,
    rows: TextRows,
    row_indices: Vec<u64>,
    start: usize,
    offset: usize,
    busy: bool,
    column_window: usize,
}

impl Grid {
    fn preview(&self, row: usize, column: usize) -> Option<&str> {
        let index = column.checked_sub(self.start + 1)?;
        self.rows.get(row)?.get(index).map(String::as_str)
    }

    fn row_number(&self, row: usize) -> u64 {
        self.row_indices
            .get(row)
            .copied()
            .unwrap_or((self.offset + row) as u64)
            + 1
    }
}

impl TableDelegate for Grid {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len() + 1
    }
    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }
    fn column(&self, index: usize, _: &App) -> Column {
        if index == 0 {
            Column::new("row", "#")
                .width(self.font * (64. / 14.))
                .fixed_left()
                .movable(false)
        } else {
            Column::new(index.to_string(), self.columns[index - 1].clone())
                .width(self.font * (220. / 14.))
                .movable(false)
        }
    }
    fn cell_text(&self, row: usize, col: usize, _: &App) -> String {
        if col == 0 {
            return self.row_number(row).to_string();
        }
        self.preview(row, col).unwrap_or_default().to_owned()
    }
    fn loading(&self, _: &App) -> bool {
        self.busy && self.rows.is_empty()
    }
    fn render_empty(
        &mut self,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
    }
    fn render_th(
        &mut self,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .text_size(self.font)
            .truncate()
            .child(self.column(col, cx).name)
    }
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if col == 0 {
            return div()
                .text_size(self.font)
                .truncate()
                .text_color(cx.theme().muted_foreground)
                .child(self.row_number(row).to_string());
        }
        let value = self.preview(row, col).unwrap_or("…");
        let is_null = value == "NULL";
        div()
            .text_size(self.font)
            .truncate()
            .when(is_null, |el| el.text_color(cx.theme().muted_foreground))
            .child(value.replace(['\r', '\n', '\t'], " "))
    }
    fn visible_columns_changed(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let start = range.start;
        let end = range.end.min(self.columns.len());
        if start >= self.start && end <= self.start + self.column_window {
            return;
        }
        let owner = self.owner.clone();
        cx.defer(move |cx| {
            let _ = owner.update(cx, |_, cx| cx.emit(Request::Columns(start)));
        });
    }
}

pub(super) struct ColumnarView {
    host: ReaderHost,
    policy: Policy,
    pub(super) status: Status,
    schema: Option<Arc<ColumnarSchema>>,
    show_schema: bool,
    filter_open: bool,
    grid: Entity<TableState<Grid>>,
    search: Entity<InputState>,
    page_input: Entity<InputState>,
    error_details: bool,
    detail: Option<Detail>,
    copy_feedback: Option<Task<()>>,
    resume_scroll: Option<(Point<Pixels>, Point<Pixels>)>,
    _subscriptions: Vec<Subscription>,
    grid_subscription: Option<Subscription>,
}

impl EventEmitter<Request> for ColumnarView {}

impl ColumnarView {
    pub fn new(
        host: ReaderHost,
        policy: Policy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let owner = cx.entity().downgrade();
        let grid = cx.new(|cx| {
            TableState::new(
                Grid {
                    font: px(14.),
                    owner,
                    columns: vec![],
                    rows: Default::default(),
                    row_indices: vec![],
                    start: 0,
                    offset: 0,
                    busy: true,
                    column_window: policy.column_window,
                },
                window,
                cx,
            )
            .cell_selectable(true)
            .row_selectable(false)
            .row_header(false)
        });
        let tr = host.translate;
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Filter rows…")));
        let page_input = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Go to page")));
        let subscriptions = vec![
            cx.subscribe(&search, |_, input, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.emit(Request::SearchChanged(input.read(cx).value().to_string()));
                    cx.notify();
                }
            }),
            cx.subscribe(&page_input, |view, _, event, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && let Ok(page) = view.page_input.read(cx).value().parse::<usize>()
                {
                    cx.emit(Request::Navigate(Navigation::Jump(page.saturating_sub(1))));
                }
            }),
        ];
        Self {
            host,
            policy,
            status: Status::default(),
            schema: None,
            show_schema: false,
            filter_open: false,
            grid,
            search,
            page_input,
            error_details: false,
            detail: None,
            copy_feedback: None,
            resume_scroll: None,
            _subscriptions: subscriptions,
            grid_subscription: None,
        }
    }

    pub fn bind_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.grid_subscription = Some(cx.subscribe_in(
            &self.grid,
            window,
            |view, grid, event, _, cx| match *event {
                TableEvent::SelectCell(row, 0) => {
                    grid.update(cx, |grid, cx| grid.set_selected_row(row, cx));
                }
                TableEvent::DoubleClickedCell(row, col) => {
                    view.inspect_cell(row, col, cx);
                }
                TableEvent::SelectCell(row, col)
                    if view.detail.as_ref().is_some_and(|detail| {
                        (detail.row, detail.column_slot + 1) != (row, col)
                    }) =>
                {
                    view.inspect_cell(row, col, cx);
                }
                _ => {}
            },
        ));
    }

    fn inspect_cell(&self, row: usize, col: usize, cx: &mut Context<Self>) -> bool {
        if col == 0 || !self.contains_cell(row, col - 1, cx) {
            return false;
        }
        let row_index = self
            .grid
            .read(cx)
            .delegate()
            .row_indices
            .get(row)
            .copied()
            .unwrap_or((self.status.page.saturating_mul(self.policy.page_rows) + row) as u64);
        cx.emit(Request::Detail {
            row,
            row_index,
            column_slot: col - 1,
            offset: 0,
        });
        true
    }

    pub fn contains_cell(&self, row: usize, column_slot: usize, cx: &App) -> bool {
        let grid = self.grid.read(cx).delegate();
        row < grid.rows.len() && column_slot < grid.columns.len()
    }

    pub fn detail_already_requested(&self, row: usize, column_slot: usize, offset: usize) -> bool {
        self.detail.as_ref().is_some_and(|detail| {
            (detail.row, detail.column_slot, detail.offset) == (row, column_slot, offset)
                && !matches!(detail.state, DetailState::Failed(_))
        })
    }

    pub(super) fn set_schema(&mut self, schema: Option<ColumnarSchema>) {
        self.schema = schema.map(Arc::new);
    }

    pub fn show_filter(&mut self, toggle: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_open = !(toggle && self.filter_open && !self.show_schema);
        if self.filter_open {
            self.show_schema = false;
            self.search.read(cx).focus_handle(cx).focus(window, cx);
        } else {
            self.grid.read(cx).focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    pub fn set_status(&mut self, status: Status, cx: &mut Context<Self>) {
        self.status = status;
        cx.notify();
    }

    pub fn reset_position(&mut self) {
        self.resume_scroll = None;
    }

    pub fn clear_detail(&mut self) {
        self.detail = None;
        self.copy_feedback = None;
    }

    pub fn publish_detail(&mut self, detail: Detail) {
        self.detail = Some(detail);
        self.copy_feedback = None;
    }

    pub(super) fn detail_content(&self) -> Option<&Entity<ReadOnlyText>> {
        let DetailState::Ready { content, .. } = &self.detail.as_ref()?.state else {
            return None;
        };
        Some(content)
    }

    fn copy_detail(&mut self, cx: &mut Context<Self>) {
        let Some(content) = self.detail_content() else {
            return;
        };
        cx.emit(Request::Copy(content.read(cx).value(cx)));
        self.copy_feedback = Some(cx.spawn(async |view, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1200))
                .await;
            let _ = view.update(cx, |view, cx| {
                view.copy_feedback = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn set_loading(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.grid.update(cx, |state, cx| {
            state.delegate_mut().busy = busy;
            cx.notify();
        });
    }

    pub fn set_columns(&mut self, columns: Vec<String>, cx: &mut Context<Self>) {
        self.grid.update(cx, |state, cx| {
            let grid = state.delegate_mut();
            grid.columns = columns;
            grid.rows = Default::default();
            grid.row_indices.clear();
            grid.start = 0;
            state.refresh(cx);
            state.clear_selection(cx);
            state.horizontal_scroll_handle.set_offset(Point::default());
            state
                .vertical_scroll_handle
                .0
                .borrow()
                .base_handle
                .set_offset(Point::default());
        });
    }

    pub fn begin_page(&mut self, reset_vertical: bool, cx: &mut Context<Self>) {
        self.grid.update(cx, |state, cx| {
            let grid = state.delegate_mut();
            grid.busy = true;
            if reset_vertical {
                grid.rows = Default::default();
                grid.row_indices.clear();
                state.clear_selection(cx);
                state
                    .vertical_scroll_handle
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(Point::default());
            }
            cx.notify();
        });
    }

    pub fn publish(
        &mut self,
        page: ColumnarPage,
        offset: usize,
        columns: Option<Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        self.grid.update(cx, |state, cx| {
            let grid = state.delegate_mut();
            let changed = columns
                .as_ref()
                .is_some_and(|columns| *columns != grid.columns);
            if let Some(columns) = columns {
                grid.columns = columns;
            }
            grid.rows = page.rows;
            grid.row_indices = page.row_indices;
            grid.start = page.start_column;
            grid.offset = offset;
            grid.busy = false;
            if changed {
                state.refresh(cx);
            } else {
                cx.notify();
            }
        });
        if let Some((vertical, horizontal)) = self.resume_scroll.take() {
            self.grid.update(cx, |state, _| {
                state
                    .vertical_scroll_handle
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(vertical);
                state.horizontal_scroll_handle.set_offset(horizontal);
            });
        }
    }

    pub fn suspend(&mut self, remember_scroll: bool, cx: &mut Context<Self>) {
        if remember_scroll && self.resume_scroll.is_none() {
            let grid = self.grid.read(cx);
            self.resume_scroll = Some((
                grid.vertical_scroll_handle.0.borrow().base_handle.offset(),
                grid.horizontal_scroll_handle.offset(),
            ));
        }
        self.grid.update(cx, |state, cx| {
            let grid = state.delegate_mut();
            grid.rows = Default::default();
            grid.row_indices.clear();
            grid.busy = false;
            cx.notify();
        });
    }

    fn filter_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let tr = self.host.translate;
        let empty = self.search.read(cx).value().is_empty();
        let current = self.status.search_column;
        let label = current
            .and_then(|idx| self.schema.as_ref()?.columns.get(idx).cloned())
            .unwrap_or_else(|| tr("All columns"));
        let owner = cx.entity().downgrade();
        let schema = self.schema.clone();
        h_flex()
            .px_2()
            .py_1()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(crate::views::form_input(&self.search, window, cx).small()),
            )
            .child(
                Button::new("columnar-filter-column")
                    .small()
                    .max_w(px(160.))
                    .overflow_hidden()
                    .label(label)
                    .icon(IconName::ChevronDown)
                    .dropdown_menu(move |menu, _, _| {
                        let scopes = std::iter::once((None, tr("All columns"))).chain(
                            schema.iter().flat_map(|schema| {
                                schema
                                    .columns
                                    .iter()
                                    .enumerate()
                                    .map(|(idx, name)| (Some(idx), name.clone()))
                            }),
                        );
                        scopes.fold(menu.scrollable(true), |menu, (column, label)| {
                            let owner = owner.clone();
                            menu.item(
                                PopupMenuItem::new(label)
                                    .checked(column == current)
                                    .on_click(move |_, window, cx| {
                                        let _ = owner.update(cx, |view, cx| {
                                            cx.emit(Request::SearchColumn(column));
                                            view.search.read(cx).focus_handle(cx).focus(window, cx);
                                        });
                                    }),
                            )
                        })
                    }),
            )
            .child(
                crate::views::icon_button(
                    "columnar-clear-filter",
                    IconName::X,
                    tr(if empty {
                        "Close filter"
                    } else {
                        "Clear filter"
                    }),
                )
                .on_click(cx.listener(|view, _, window, cx| {
                    if view.search.read(cx).value().is_empty() {
                        view.show_filter(true, window, cx);
                        return;
                    }
                    view.search
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    view.search.read(cx).focus_handle(cx).focus(window, cx);
                    cx.emit(Request::SearchChanged(String::new()));
                    cx.notify();
                })),
            )
    }

    fn structure(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(schema) = self.schema.as_ref() else {
            return div().into_any_element();
        };
        let tr = self.host.translate;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;

        let mut summary_rows: Vec<(String, String)> =
            vec![(tr("Format"), schema.format_label.clone())];
        if let Some(version) = &schema.format_version {
            summary_rows.push((tr("Version"), version.clone()));
        }
        if let Some(rows) = schema.row_count.or(self.status.total) {
            summary_rows.push((tr("Rows"), rows.to_string()));
        }
        summary_rows.push((tr("Columns"), schema.columns.len().to_string()));
        if let Some(batches) = schema.batch_count {
            let label = if schema.format_label == "Parquet" {
                tr("Row groups")
            } else {
                tr("Record batches")
            };
            summary_rows.push((label, batches.to_string()));
        }
        if !schema.compression.is_empty() {
            summary_rows.push((tr("Compression"), schema.compression.join(", ")));
        }
        if let Some(created_by) = &schema.created_by {
            summary_rows.push((tr("Created by"), created_by.clone()));
        }

        v_flex()
            .id("columnar-structure")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .border_b_1()
                    .border_color(border)
                    .child(div().flex_1().text_sm().child(tr("Metadata"))),
            )
            .children(summary_rows.into_iter().map(|(label, value)| {
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_3()
                    .min_h(px(28.))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(border.opacity(0.55))
                    .text_sm()
                    .child(
                        div()
                            .w(px(160.))
                            .flex_shrink_0()
                            .text_color(muted)
                            .child(label),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(value))
            }))
            .children(schema.metadata.iter().map(|entry| {
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_3()
                    .min_h(px(28.))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(border.opacity(0.55))
                    .text_sm()
                    .child(
                        div()
                            .w(px(160.))
                            .flex_shrink_0()
                            .truncate()
                            .text_color(muted)
                            .child(entry.key.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(entry.value.clone()),
                    )
            }))
            .child(
                h_flex()
                    .px_3()
                    .pt_3()
                    .pb_1()
                    .gap_2()
                    .border_b_1()
                    .border_color(border)
                    .child(div().flex_1().text_sm().child(tr("Columns"))),
            )
            .children(schema.fields.iter().map(|field| {
                let indent = px((field.depth.min(6) * 16) as f32);
                let null_info = match field.null_count {
                    Some(count) => format!("{} {}", count, tr("nulls")),
                    None => String::new(),
                };
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_3()
                    .min_h(px(28.))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(border.opacity(0.55))
                    .text_sm()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl(indent)
                            .truncate()
                            .child(field.name.clone()),
                    )
                    .child(
                        div()
                            .w(relative(0.32))
                            .truncate()
                            .text_color(muted)
                            .child(field.data_type.clone()),
                    )
                    .child(
                        h_flex()
                            .w(relative(0.28))
                            .min_w_0()
                            .gap_2()
                            .child(div().flex_shrink_0().text_color(muted).child(
                                if field.nullable {
                                    "NULLABLE"
                                } else {
                                    "NOT NULL"
                                },
                            ))
                            .when(!null_info.is_empty(), |row| {
                                row.child(div().truncate().text_color(muted).child(null_info))
                            }),
                    )
            }))
            .into_any_element()
    }

    fn last_page(&self) -> Option<usize> {
        self.status
            .total
            .map(|n| n.saturating_sub(1) as usize / self.policy.page_rows)
    }
}

impl Render for ColumnarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let font = (self.host.data_font)(cx);
        if self.grid.read(cx).delegate().font != font {
            self.grid.update(cx, |state, cx| {
                state.delegate_mut().font = font;
                state.refresh(cx);
                if let Some((row, col)) = state.selected_cell() {
                    state.scroll_to_row(row, cx);
                    state.scroll_to_col(col, cx);
                }
            });
        }
        let tr = self.host.translate;
        let has_filter = !self.search.read(cx).value().is_empty();
        let schema_ready = self.schema.is_some();
        let show_structure = self.show_schema && schema_ready;
        let busy = self.status.busy;
        let last = self.last_page();
        let rows = self.grid.read(cx).delegate().rows.len();

        let header_title = match self.schema.as_ref() {
            Some(schema) => format!(
                "{} · {} {}",
                schema.format_label,
                schema.columns.len(),
                tr("Columns")
            ),
            None => String::new(),
        };

        let total_columns = self.schema.as_ref().map_or(0, |s| s.columns.len());
        let selected_count = self.status.selected_columns.len();
        let columns_label = if total_columns > 0 && selected_count < total_columns {
            format!("{} ({}/{})", tr("Columns"), selected_count, total_columns)
        } else {
            tr("Columns")
        };
        let selected_set = self.status.selected_columns.clone();
        let schema_for_cols = self.schema.clone();
        let owner_for_cols = cx.entity().downgrade();

        let mut main = v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .child(
                h_flex()
                    .h(px(34.))
                    .flex_shrink_0()
                    .px_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(header_title),
                    )
                    .when(schema_ready && total_columns > 0 && !show_structure, |bar| {
                        bar.child(
                            Button::new("columnar-select-columns")
                                .small()
                                .ghost()
                                .max_w(px(170.))
                                .overflow_hidden()
                                .label(columns_label)
                                .icon(IconName::ChevronDown)
                                .dropdown_menu(move |menu, _, _| {
                                    let owner_all = owner_for_cols.clone();
                                    let all_selected = selected_set.len() == total_columns;
                                    let menu = menu.scrollable(true).item(
                                        PopupMenuItem::new(tr("All columns"))
                                            .checked(all_selected)
                                            .on_click(move |_, _, cx| {
                                                let _ = owner_all.update(cx, |_, cx| {
                                                    cx.emit(Request::SelectAllColumns);
                                                });
                                            }),
                                    );
                                    schema_for_cols.iter().flat_map(|s| s.columns.iter().enumerate()).fold(
                                        menu,
                                        |menu, (idx, name)| {
                                            let owner = owner_for_cols.clone();
                                            let checked = selected_set.contains(&idx);
                                            menu.item(
                                                PopupMenuItem::new(name.clone())
                                                    .checked(checked)
                                                    .on_click(move |_, _, cx| {
                                                        let _ = owner.update(cx, |_, cx| {
                                                            cx.emit(Request::ToggleColumn(idx));
                                                        });
                                                    }),
                                            )
                                        },
                                    )
                                }),
                        )
                    })
                    .child(
                        crate::views::icon_button("columnar-data", IconName::Table, tr("Data"))
                            .ghost()
                            .selected(!show_structure)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.show_schema = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::views::icon_button(
                            "columnar-structure-tab",
                            IconName::ListTree,
                            tr("Structure"),
                        )
                        .ghost()
                        .selected(show_structure)
                        .disabled(!schema_ready)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.show_schema = true;
                            cx.notify();
                        })),
                    )
                    .child(
                        crate::views::icon_button(
                            "columnar-filter",
                            IconName::Search,
                            tr("Filter rows…"),
                        )
                        .selected(has_filter || self.filter_open && !show_structure)
                        .disabled(!schema_ready)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.show_filter(true, window, cx)
                        })),
                    )
                    .child(
                        crate::views::icon_button(
                            "columnar-refresh",
                            IconName::RefreshCw,
                            tr("Refresh"),
                        )
                        .disabled(busy)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(Request::Refresh))),
                    ),
            )
            .when(self.filter_open && !show_structure, |main| {
                main.child(self.filter_bar(window, cx))
            })
            .when(self.status.error.is_some() || self.status.count_error, |el| {
                let details = self.status.error.clone().unwrap_or_else(|| {
                    tr("Row count timed out. Retry with more time; available pages can still be browsed.")
                });
                el.child(
                    v_flex()
                        .gap_2()
                        .px_2()
                        .py_2()
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("columnar-error-details")
                                        .small()
                                        .label(tr(if self.status.error.is_some() {
                                            "Preview unavailable"
                                        } else {
                                            "Row count unavailable"
                                        }))
                                        .tooltip(tr("Show error details"))
                                        .selected(self.error_details)
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.error_details = !view.error_details;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("columnar-retry")
                                        .small()
                                        .label(tr(if busy { "Retrying…" } else { "Retry" }))
                                        .disabled(busy)
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.error_details = false;
                                            cx.emit(Request::Retry);
                                        })),
                                ),
                        )
                        .when(self.error_details, |el| {
                            el.child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(details),
                            )
                        }),
                )
            })
            .when(show_structure, |main| main.child(self.structure(cx)))
            .when(!show_structure, |main| {
                main.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .relative()
                        .child(DataTable::new(&self.grid).bordered(false).stripe(true).with_size(gpui_kit::component::Size::Size(font * 1.5 + px(9.))))
                        .when(!busy && self.status.error.is_none() && rows == 0, |grid| {
                            grid.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(tr(if has_filter {
                                        "No matching rows"
                                    } else {
                                        "No rows"
                                    })),
                            )
                        }),
                )
            })
            .when(!show_structure && schema_ready, |main| {
                main.child(super::super::controls::floating(
                    "columnar-controls",
                    super::super::controls::ActionBindings::new()
                        .action(
                            "first",
                            crate::views::icon_button(
                                "first",
                                IconName::ChevronsLeft,
                                tr("First page"),
                            )
                            .disabled(busy || self.status.page == 0)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(Request::Navigate(Navigation::First));
                            })),
                        )
                        .action(
                            "previous",
                            crate::views::icon_button(
                                "previous",
                                IconName::ChevronLeft,
                                tr("Previous page"),
                            )
                            .disabled(busy || self.status.page == 0)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(Request::Navigate(Navigation::Previous));
                            })),
                        )
                        .action(
                            "page-input",
                            div()
                                .w(px(80.))
                                .child(crate::views::form_input(&self.page_input, window, cx).small()),
                        )
                        .action(
                            "page-status",
                            div().child(format!(
                                "{} / {}",
                                self.status.page + 1,
                                last.map(|n| (n + 1).to_string())
                                    .unwrap_or_else(|| "…".into())
                            )),
                        )
                        .action(
                            "next",
                            crate::views::icon_button(
                                "next",
                                IconName::ChevronRight,
                                tr("Next page"),
                            )
                            .disabled(busy || !self.status.more)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(Request::Navigate(Navigation::Next));
                            })),
                        )
                        .action(
                            "last",
                            crate::views::icon_button(
                                "last",
                                IconName::ChevronsRight,
                                tr("Last page"),
                            )
                            .disabled(busy || last.is_none() || last == Some(self.status.page))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(Request::Navigate(Navigation::Last));
                            })),
                        )
                        .action(
                            "status",
                            div().flex_1().text_sm().child(format!(
                                "{}: {} · {}–{}",
                                tr("Rows"),
                                self.status
                                    .total
                                    .map(|n| n.to_string())
                                    .unwrap_or_else(|| "…".into()),
                                if rows == 0 {
                                    0
                                } else {
                                    self.status.page.saturating_mul(self.policy.page_rows) + 1
                                },
                                self.status.page.saturating_mul(self.policy.page_rows) + rows
                            )),
                        ),
                    cx,
                ))
            });

        if !show_structure && let Some(detail) = self.detail.as_ref() {
            let (row, row_index, column_slot, offset) = (
                detail.row,
                detail.row_index,
                detail.column_slot,
                detail.offset,
            );
            let loading = matches!(detail.state, DetailState::Loading);
            let more = matches!(detail.state, DetailState::Ready { more: true, .. });
            let content = match &detail.state {
                DetailState::Loading => super::super::controls::loading(tr("Loading…"), cx),
                DetailState::Ready { content, .. } => content.clone().into_any_element(),
                DetailState::Failed(error) => div()
                    .p_2()
                    .text_sm()
                    .child(error.clone())
                    .child(
                        Button::new("columnar-value-retry")
                            .small()
                            .label(tr("Retry"))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(Request::Detail {
                                    row,
                                    row_index,
                                    column_slot,
                                    offset,
                                });
                            })),
                    )
                    .into_any_element(),
            };
            main = main.child(
                v_flex()
                    .h(relative(0.36))
                    .min_h(px(96.))
                    .max_h(px(260.))
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .gap_1()
                            .px_2()
                            .child(div().flex_1().min_w_0().truncate().text_sm().child(format!(
                                "{} · {} {}",
                                detail.column_name,
                                tr("Row"),
                                row_index + 1,
                            )))
                            .child(
                                crate::views::icon_button(
                                    "value-prev",
                                    IconName::ChevronLeft,
                                    tr("Previous page"),
                                )
                                .disabled(loading || offset == 0)
                                .on_click(cx.listener(
                                    move |v, _, _, cx| {
                                        cx.emit(Request::Detail {
                                            row,
                                            row_index,
                                            column_slot,
                                            offset: offset.saturating_sub(v.policy.text_page_bytes),
                                        });
                                    },
                                )),
                            )
                            .child(
                                crate::views::icon_button(
                                    "value-next",
                                    IconName::ChevronRight,
                                    tr("Next page"),
                                )
                                .disabled(!more)
                                .on_click(cx.listener(
                                    move |v, _, _, cx| {
                                        cx.emit(Request::Detail {
                                            row,
                                            row_index,
                                            column_slot,
                                            offset: offset.saturating_add(v.policy.text_page_bytes),
                                        });
                                    },
                                )),
                            )
                            .child(
                                crate::views::icon_button(
                                    "value-copy",
                                    if self.copy_feedback.is_some() {
                                        IconName::Check
                                    } else {
                                        IconName::Copy
                                    },
                                    tr(if offset > 0 || more {
                                        "Copy page"
                                    } else {
                                        "Copy cell value"
                                    }),
                                )
                                .disabled(self.detail_content().is_none())
                                .on_click(cx.listener(|view, _, _, cx| view.copy_detail(cx))),
                            )
                            .child(
                                crate::views::icon_button("value-close", IconName::X, tr("Close"))
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(Request::CloseDetail);
                                    })),
                            ),
                    )
                    .child(div().flex_1().min_h_0().child(content)),
            );
        }

        h_flex()
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                let grid = view.grid.read(cx);
                if event.keystroke.key == "enter"
                    && grid.focus_handle(cx).is_focused(window)
                    && let Some((row, column)) = grid.selected_cell()
                    && view.inspect_cell(row, column, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .on_action(
                cx.listener(|view, _: &gpui_kit::component::input::Copy, window, cx| {
                    let state = view.grid.read(cx);
                    if !state.focus_handle(cx).is_focused(window) {
                        cx.propagate();
                        return;
                    }
                    let grid = state.delegate();
                    let value = match state.selection() {
                        TableSelection::Cell(row, 0) => {
                            grid.rows.get(row).map(|_| grid.row_number(row).to_string())
                        }
                        TableSelection::Cell(row, column) => {
                            grid.preview(row, column).map(str::to_owned)
                        }
                        TableSelection::Row(row) => grid.rows.get(row).map(|cells| {
                            cells
                                .iter()
                                .map(|cell| {
                                    if cell.contains(['\t', '\n', '\r', '"']) {
                                        format!("\"{}\"", cell.replace('"', "\"\""))
                                    } else {
                                        cell.clone()
                                    }
                                })
                                .collect::<Vec<_>>()
                                .join("\t")
                        }),
                        _ => None,
                    };
                    if let Some(value) = value {
                        cx.emit(Request::Copy(value));
                    } else {
                        cx.propagate();
                    }
                }),
            )
            .size_full()
            .min_h_0()
            .child(main)
    }
}
