//! Retained SQLite presentation consumes prepared cells and emits query requests.
use super::super::source::ReadOnlyText;
use crate::views::reader::contract::ReaderHost;
use glim_core::{resources::TextRows, table::SqlitePage};
use gpui_kit::base::Selectable;
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
        h_flex,
        input::{InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        table::{
            Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableSelection, TableState,
        },
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use std::{ops::Range, sync::Arc};

pub(super) struct TableEntry {
    pub name: String,
    pub is_view: bool,
}

pub(super) struct Schema {
    pub names: Vec<String>,
    pub definition: String,
    pub fields: Vec<SchemaField>,
}

pub(super) struct SchemaField {
    pub name: String,
    pub declared_type: String,
    pub not_null: bool,
    pub default_value: Option<String>,
    pub primary_key: usize,
}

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
    SearchColumn(Option<String>),
    Refresh,
    SelectTable(String),
    Sort(Option<(usize, bool)>),
    Columns(usize),
    Navigate(Navigation),
    Retry,
    Detail {
        row: usize,
        column: usize,
        offset: usize,
    },
    CloseDetail,
    Copy(String),
}
#[derive(Default)]
pub(super) struct Status {
    pub table: String,
    pub search_column: Option<String>,
    pub page: usize,
    pub total: Option<u64>,
    pub more: bool,
    pub error: Option<String>,
    pub count_error: bool,
    pub busy: bool,
}
pub(super) struct Detail {
    pub row: usize,
    pub column: usize,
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
    owner: WeakEntity<SqliteView>,
    columns: Vec<String>,
    rows: TextRows,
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
                .sortable()
                .movable(false)
        }
    }
    fn cell_text(&self, row: usize, col: usize, _: &App) -> String {
        if col == 0 {
            return (self.offset + row + 1).to_string();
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
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let value = if col == 0 {
            (self.offset + row + 1).to_string()
        } else {
            self.preview(row, col).unwrap_or("…").to_owned()
        };
        div()
            .text_size(self.font)
            .truncate()
            .child(value.replace(['\r', '\n', '\t'], " "))
    }
    fn perform_sort(
        &mut self,
        col: usize,
        sort: ColumnSort,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        if col == 0 {
            return;
        }
        let request = Request::Sort(match sort {
            ColumnSort::Default => None,
            ColumnSort::Ascending => Some((col - 1, false)),
            ColumnSort::Descending => Some((col - 1, true)),
        });
        let owner = self.owner.clone();
        cx.defer(move |cx| {
            let _ = owner.update(cx, |_, cx| cx.emit(request));
        });
    }
    fn visible_columns_changed(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        // The table excludes its fixed row-number column from this range.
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

pub(super) struct SqliteView {
    host: ReaderHost,
    policy: Policy,
    pub(super) status: Status,
    tables: Arc<[TableEntry]>,
    schema: Option<Arc<Schema>>,
    show_schema: bool,
    filter_open: bool,
    grid: Entity<TableState<Grid>>,
    search: Entity<InputState>,
    table_search: Entity<InputState>,
    page_input: Entity<InputState>,
    error_details: bool,
    detail: Option<Detail>,
    copy_feedback: Option<Task<()>>,
    resume_scroll: Option<(Point<Pixels>, Point<Pixels>)>,
    _subscriptions: Vec<Subscription>,
    grid_subscription: Option<Subscription>,
}
impl EventEmitter<Request> for SqliteView {}
impl SqliteView {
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
        let table_search =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("Filter tables and views…")));
        let page_input = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Go to page")));
        let subscriptions = vec![
            cx.subscribe(&table_search, |_, _, _: &InputEvent, cx| cx.notify()),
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
            tables: Arc::from([]),
            schema: None,
            show_schema: false,
            filter_open: false,
            grid,
            search,
            table_search,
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
            |view, grid, event, _, cx| {
                match *event {
                    TableEvent::SelectCell(row, 0) => {
                        grid.update(cx, |grid, cx| grid.set_selected_row(row, cx));
                    }
                    TableEvent::DoubleClickedCell(row, col) => {
                        view.inspect_cell(row, col, cx);
                    }
                    TableEvent::SelectCell(row, col)
                        if view.detail.as_ref().is_some_and(|detail| {
                            (detail.row, detail.column + 1) != (row, col)
                        }) =>
                    {
                        view.inspect_cell(row, col, cx);
                    }
                    _ => {}
                }
            },
        ));
    }
    fn inspect_cell(&self, row: usize, col: usize, cx: &mut Context<Self>) -> bool {
        if col == 0 || !self.contains_cell(row, col - 1, cx) {
            return false;
        }
        cx.emit(Request::Detail {
            row,
            column: col - 1,
            offset: 0,
        });
        true
    }
    pub fn contains_cell(&self, row: usize, column: usize, cx: &App) -> bool {
        let grid = self.grid.read(cx).delegate();
        row < grid.rows.len() && column < grid.columns.len()
    }
    pub fn detail_already_requested(&self, row: usize, column: usize, offset: usize) -> bool {
        self.detail.as_ref().is_some_and(|detail| {
            (detail.row, detail.column, detail.offset) == (row, column, offset)
                && !matches!(detail.state, DetailState::Failed(_))
        })
    }
    pub(super) fn set_tables(&mut self, tables: Vec<TableEntry>) {
        self.tables = tables.into();
    }
    pub(super) fn set_schema(&mut self, schema: Option<Schema>) {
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
    pub fn has_rows(&self, cx: &App) -> bool {
        !self.grid.read(cx).delegate().rows.is_empty()
    }
    #[cfg(test)]
    pub(super) fn visible_cells(&self, cx: &App) -> Vec<Vec<String>> {
        self.grid.read(cx).delegate().rows.to_vec()
    }
    #[cfg(test)]
    pub(super) fn search_input(&self) -> Entity<InputState> {
        self.search.clone()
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
        page: SqlitePage,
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
            grid.busy = false;
            cx.notify();
        });
    }
    fn filter_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let tr = self.host.translate;
        let empty = self.search.read(cx).value().is_empty();
        let current = self.status.search_column.clone();
        let label = current.clone().unwrap_or_else(|| tr("All columns"));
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
                Button::new("sqlite-filter-column")
                    .small()
                    .max_w(px(160.))
                    .overflow_hidden()
                    .label(label)
                    .icon(gpui_kit::assets::IconName::ChevronDown)
                    .dropdown_menu(move |menu, _, _| {
                        let scopes = std::iter::once(None).chain(
                            schema
                                .iter()
                                .flat_map(|schema| schema.names.iter().cloned().map(Some)),
                        );
                        scopes.fold(menu.scrollable(true), |menu, column| {
                            let owner = owner.clone();
                            let label = column.clone().unwrap_or_else(|| tr("All columns"));
                            menu.item(
                                PopupMenuItem::new(label)
                                    .checked(column == current)
                                    .on_click(move |_, window, cx| {
                                        let _ = owner.update(cx, |view, cx| {
                                            cx.emit(Request::SearchColumn(column.clone()));
                                            view.search.read(cx).focus_handle(cx).focus(window, cx);
                                        });
                                    }),
                            )
                        })
                    }),
            )
            .child(
                crate::views::icon_button(
                    "sqlite-clear-filter",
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
        let definition = schema.clone();
        v_flex()
            .id("sqlite-structure")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().flex_1().text_sm().child(tr("Columns")))
                    .child(
                        crate::views::icon_button(
                            "sqlite-show-definition",
                            IconName::Code,
                            tr("View SQL"),
                        )
                        .ghost()
                        .on_click(cx.listener(move |_, _, window, cx| {
                            super::super::source::show_sql_definition(
                                definition.definition.clone(),
                                window,
                                cx,
                            );
                        })),
                    ),
            )
            .children(schema.fields.iter().map(|field| {
                let name = field.name.clone();
                let default_value = field.default_value.clone();
                let primary_key = field.primary_key;
                let not_null = field.not_null;
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_3()
                    .min_h(px(28.))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(cx.theme().border.opacity(0.55))
                    .text_sm()
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(
                        div()
                            .w(relative(0.22))
                            .truncate()
                            .text_color(cx.theme().muted_foreground)
                            .child(field.declared_type.clone()),
                    )
                    .child(
                        h_flex()
                            .w(relative(0.42))
                            .min_w_0()
                            .gap_2()
                            .when(primary_key > 0, |row| {
                                row.child(div().flex_shrink_0().child(format!("PK {primary_key}")))
                            })
                            .when(not_null, |row| {
                                row.child(div().flex_shrink_0().child("NOT NULL"))
                            })
                            .when_some(default_value, |row, default_value| {
                                row.child(
                                    div()
                                        .truncate()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!("DEFAULT {default_value}")),
                                )
                            }),
                    )
            }))
            .into_any_element()
    }
    fn sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let tr = self.host.translate;
        let filter = self.table_search.read(cx).value().to_lowercase();
        let muted = cx.theme().muted_foreground;
        let mut list = div()
            .id("sqlite-relations")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let mut matches = false;
        for is_view in [false, true] {
            let mut relations = self
                .tables
                .iter()
                .filter(|relation| {
                    relation.is_view == is_view
                        && (filter.is_empty() || relation.name.to_lowercase().contains(&filter))
                })
                .peekable();
            if relations.peek().is_none() {
                continue;
            }
            matches = true;
            list = list.child(
                div()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .text_xs()
                    .text_color(muted)
                    .child(tr(if is_view { "Views" } else { "Tables" })),
            );
            list = list.children(relations.map(|relation| {
                let name: SharedString = relation.name.clone().into();
                Button::new((ElementId::from("sqlite-relation"), name.clone()))
                    .small()
                    .ghost()
                    .w_full()
                    .px_3()
                    .rounded(px(0.))
                    .selected(relation.name == self.status.table)
                    .child(div().w_full().text_left().truncate().child(name.clone()))
                    .tooltip(name.clone())
                    .accessibility_label(name.clone())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(Request::SelectTable(name.to_string()));
                    }))
            }));
        }
        if !matches && !filter.is_empty() && !self.status.busy {
            list = list.child(
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(muted)
                    .child(tr("No matching tables or views")),
            );
        }
        v_flex()
            .w(px(210.))
            .max_w(relative(0.38))
            .h_full()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .p_2()
                    .child(crate::views::form_input(&self.table_search, window, cx).small()),
            )
            .child(list)
    }
    fn last_page(&self) -> Option<usize> {
        self.status
            .total
            .map(|n| n.saturating_sub(1) as usize / self.policy.page_rows)
    }
}
impl Render for SqliteView {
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
        let empty_database = self.tables.is_empty();
        let has_filter = !self.search.read(cx).value().is_empty();
        let scheme_ready = self.schema.is_some();
        let show_structure = self.show_schema && scheme_ready;
        let busy = self.status.busy;
        let last = self.last_page();
        let rows = self.grid.read(cx).delegate().rows.len();
        let mut main = v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .when(!self.status.table.is_empty(), |main| main.child(
                h_flex().h(px(34.)).flex_shrink_0().px_2().gap_1()
                    .border_b_1().border_color(cx.theme().border)
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(self.status.table.clone()))
                    .child(crate::views::icon_button("sqlite-data", IconName::Table, tr("Data"))
                        .ghost().selected(!show_structure)
                        .on_click(cx.listener(|view, _, _, cx| { view.show_schema = false; cx.notify(); })))
                    .child(crate::views::icon_button("sqlite-structure-tab", IconName::ListTree, tr("Structure"))
                        .ghost().selected(show_structure).disabled(!scheme_ready)
                        .on_click(cx.listener(|view, _, _, cx| { view.show_schema = true; cx.notify(); })))
                    .child(crate::views::icon_button("sqlite-filter", gpui_kit::assets::IconName::Search, tr("Filter rows…"))
                        .selected(has_filter || self.filter_open && !show_structure).disabled(!scheme_ready)
                        .on_click(cx.listener(|view, _, window, cx| view.show_filter(true, window, cx))))
                    .child(crate::views::icon_button("sqlite-refresh", gpui_kit::assets::IconName::RefreshCw, tr("Refresh"))
                        .disabled(busy).on_click(cx.listener(|_, _, _, cx| cx.emit(Request::Refresh)))),
            ))
            .when(self.filter_open && !show_structure, |main| main.child(self.filter_bar(window, cx)))
            .when(self.status.error.is_some() || self.status.count_error, |el| {
                let details = self.status.error.clone().unwrap_or_else(||
                    tr("Row count timed out. Retry with more time; available pages can still be browsed."));
                el.child(
                    v_flex().gap_2().px_2().pb_2()
                        .child(h_flex().gap_2()
                            .child(Button::new("sqlite-error-details").small()
                                .label(tr(if self.status.error.is_some() { "Preview unavailable" } else { "Row count unavailable" }))
                                .tooltip(tr("Show error details"))
                                .selected(self.error_details)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.error_details = !view.error_details;
                                    cx.notify();
                                })))
                            .child(Button::new("sqlite-retry").small()
                                .label(tr(if busy { "Retrying…" } else { "Retry" }))
                                .disabled(busy)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.error_details = false;
                                    cx.emit(Request::Retry);
                                }))))
                        .when(self.error_details, |el| el.child(
                            div().text_sm().text_color(cx.theme().muted_foreground).child(details))),
                )
            })
            .when(show_structure, |main| main.child(self.structure(cx)))
            .when(!show_structure, |main| main.child(
                div().flex_1().min_h_0().relative()
                    .child(DataTable::new(&self.grid).bordered(false).stripe(true).with_size(gpui_kit::component::Size::Size(font * 1.5 + px(9.))))
                    .when(!busy && self.status.error.is_none() && rows == 0, |grid| grid.child(
                        div().absolute().inset_0().flex().items_center().justify_center()
                            .text_sm().text_color(cx.theme().muted_foreground)
                            .child(tr(if empty_database { "No tables or views" } else if has_filter { "No matching rows" } else { "No rows" })),
                    )),
            ))
            .when(!show_structure && scheme_ready, |main| main.child(super::super::controls::floating("sqlite-controls",
                super::super::controls::ActionBindings::new()
                    .action("first",
                        crate::views::icon_button("first", gpui_kit::assets::IconName::ChevronsLeft, tr("First page"))
                            .disabled(busy || self.status.page == 0)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(Request::Navigate(Navigation::First));
                            })),
                    )
                    .action("previous",
                        crate::views::icon_button("previous", gpui_kit::assets::IconName::ChevronLeft, tr("Previous page"))
                            .disabled(busy || self.status.page == 0)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(Request::Navigate(Navigation::Previous));
                            })),
                    )
                    .action("page-input",div().w(px(80.)).child(crate::views::form_input(&self.page_input, window, cx).small()))
                    .action("page-status",div().child(format!(
                            "{} / {}",
                            self.status.page + 1,
                            last.map(|n| (n + 1).to_string())
                                .unwrap_or_else(|| "…".into())
                        )))
                    .action("next",
                        crate::views::icon_button("next", gpui_kit::assets::IconName::ChevronRight, tr("Next page"))
                            .disabled(busy || !self.status.more)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(Request::Navigate(Navigation::Next));
                            })),
                    )
                    .action("last",
                        crate::views::icon_button("last", gpui_kit::assets::IconName::ChevronsRight, tr("Last page"))
                            .disabled(busy || last.is_none() || last == Some(self.status.page))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(Request::Navigate(Navigation::Last));
                            })),
                    )
                    .action("status",div().flex_1().text_sm().child(format!(
                            "{}: {} · {}–{}",
                            tr("Rows"),
                            self.status.total
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| "…".into()),
                            if rows == 0 {
                                0
                            } else {
                                self.status.page.saturating_mul(self.policy.page_rows) + 1
                            },
                            self.status.page.saturating_mul(self.policy.page_rows) + rows
                        ))),
                cx,
            )));
        if !show_structure && let Some(detail) = self.detail.as_ref() {
            let (row, column, offset) = (detail.row, detail.column, detail.offset);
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
                        Button::new("sqlite-value-retry")
                            .small()
                            .label(tr("Retry"))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(Request::Detail {
                                    row,
                                    column,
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
                                    self.grid
                                        .read(cx)
                                        .delegate()
                                        .columns
                                        .get(column)
                                        .cloned()
                                        .unwrap_or_default(),
                                    tr("Row"),
                                    self.status.page.saturating_mul(self.policy.page_rows)
                                        + row
                                        + 1,
                                )))
                            .child(
                                crate::views::icon_button(
                                    "value-prev",
                                    gpui_kit::assets::IconName::ChevronLeft,
                                    tr("Previous page"),
                                )
                                .disabled(loading || offset == 0)
                                .on_click(cx.listener(
                                    move |v, _, _, cx| {
                                        cx.emit(Request::Detail {
                                            row,
                                            column,
                                            offset: offset.saturating_sub(v.policy.text_page_bytes),
                                        });
                                    },
                                )),
                            )
                            .child(
                                crate::views::icon_button(
                                    "value-next",
                                    gpui_kit::assets::IconName::ChevronRight,
                                    tr("Next page"),
                                )
                                .disabled(!more)
                                .on_click(cx.listener(
                                    move |v, _, _, cx| {
                                        cx.emit(Request::Detail {
                                            row,
                                            column,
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
                                crate::views::icon_button(
                                    "value-close",
                                    gpui_kit::assets::IconName::X,
                                    tr("Close"),
                                )
                                .on_click(cx.listener(
                                    |_, _, _, cx| {
                                        cx.emit(Request::CloseDetail);
                                    },
                                )),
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
                        TableSelection::Cell(row, 0) => grid
                            .rows
                            .get(row)
                            .map(|_| (grid.offset + row + 1).to_string()),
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
            .child(self.sidebar(window, cx))
            .child(main)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ColumnSort, InputEvent, Navigation, Policy, ReaderHost, Request, SqlitePage, SqliteView,
        TableDelegate, TableEvent,
    };
    use glim_core::resources::{ResourcePool, TextRowsBuilder};
    use gpui_kit::{AnyWindowHandle, AppContext, Entity, TestAppContext, WindowOptions, point, px};
    use std::{cell::RefCell, rc::Rc};

    fn open(cx: &mut TestAppContext, pool: &ResourcePool) -> (AnyWindowHandle, Entity<SqliteView>) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| {
                    let mut view = SqliteView::new(
                        ReaderHost {
                            data_font: |_| gpui_kit::px(14.),
                            translate: str::to_owned,
                            action: |_, _, _| {},
                            resources: pool.clone(),
                        },
                        Policy {
                            page_rows: 100,
                            column_window: 2,
                            text_page_bytes: 1024,
                        },
                        window,
                        cx,
                    );
                    view.bind_window(window, cx);
                    view
                })
            })
            .unwrap()
        })
    }
    fn page(pool: &ResourcePool) -> SqlitePage {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../../tests/fixtures/reader-contracts/table.json"
        ))
        .unwrap();
        let mut rows = TextRowsBuilder::new(pool);
        for row in fixture["rows"].as_array().unwrap() {
            rows.try_push(row.as_array().unwrap().iter().map(|v| v.as_str().unwrap()))
                .unwrap();
        }
        SqlitePage {
            rows: rows.finish(),
            more: true,
            start_column: 4,
        }
    }

    #[gpui_kit::test]
    fn fixed_page_handoff_and_suspension_preserve_cells_positions_and_admission(
        cx: &mut TestAppContext,
    ) {
        let pool = ResourcePool::with_budgets(0, 16 * 1024);
        let (_, view) = open(cx, &pool);
        let first = page(&pool);
        let pointer = first.rows[1][2].as_ptr();
        let bytes = pool.snapshot().working_bytes;
        cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.status.table = "中文 table".into();
                view.status.page = 2;
                view.publish(
                    first,
                    200,
                    Some((0..8).map(|n| format!("column {n}")).collect()),
                    cx,
                );
                let grid = view.grid.read(cx).delegate();
                assert_eq!(grid.rows[1][2].as_ptr(), pointer);
                assert_eq!(grid.cell_text(1, 7, cx), "line 1\nline 2 \"yes\"");
                assert_eq!(grid.cell_text(1, 0, cx), "202");
                assert_eq!(grid.cell_text(0, 1, cx), "");
                assert_eq!(pool.snapshot().working_bytes, bytes);
                let vertical = point(px(0.), px(-64.));
                let horizontal = point(px(-120.), px(0.));
                view.grid.update(cx, |grid, _| {
                    grid.vertical_scroll_handle
                        .0
                        .borrow()
                        .base_handle
                        .set_offset(vertical);
                    grid.horizontal_scroll_handle.set_offset(horizontal);
                });
                view.suspend(true, cx);
                view.suspend(false, cx);
                assert_eq!(pool.snapshot().working_bytes, 0);
                assert_eq!((&*view.status.table, view.status.page), ("中文 table", 2));
                view.begin_page(false, cx);
                view.set_loading(false, cx);
                assert_eq!(view.resume_scroll, Some((vertical, horizontal)));
                view.publish(page(&pool), 200, None, cx);
                let grid = view.grid.read(cx);
                assert_eq!(
                    grid.vertical_scroll_handle.0.borrow().base_handle.offset(),
                    vertical
                );
                assert_eq!(grid.horizontal_scroll_handle.offset(), horizontal);
                view.suspend(false, cx);
                assert_eq!(pool.snapshot().working_bytes, 0);
            })
        });
    }

    #[gpui_kit::test]
    fn controls_emit_search_sort_column_and_detail_requests_without_a_database(
        cx: &mut TestAppContext,
    ) {
        let pool = ResourcePool::with_budgets(0, 16 * 1024);
        let (handle, view) = open(cx, &pool);
        let requests = Rc::new(RefCell::new(Vec::new()));
        let received = requests.clone();
        let _subscription = cx.update(|cx| {
            cx.subscribe(&view, move |_, event: &Request, _| {
                received.borrow_mut().push(event.clone());
            })
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |view, cx| {
                view.search.update(cx, |input, cx| {
                    input.set_value("中文 filter", window, cx);
                    cx.emit(InputEvent::Change);
                });
                view.page_input.update(cx, |input, cx| {
                    input.set_value("3", window, cx);
                    cx.emit(InputEvent::PressEnter {
                        secondary: false,
                        shift: false,
                    });
                });
                view.publish(
                    page(&pool),
                    200,
                    Some((0..8).map(|n| format!("column {n}")).collect()),
                    cx,
                );
                view.grid.update(cx, |grid, cx| {
                    grid.delegate_mut()
                        .perform_sort(7, ColumnSort::Descending, window, cx);
                    grid.delegate_mut()
                        .visible_columns_changed(7..8, window, cx);
                    cx.emit(TableEvent::DoubleClickedCell(1, 7));
                });
            });
        })
        .unwrap();
        cx.run_until_parked();
        let requests = requests.borrow();
        assert!(
            requests
                .iter()
                .any(|r| matches!(r, Request::SearchChanged(value) if value == "中文 filter"))
        );
        assert!(
            requests
                .iter()
                .any(|r| matches!(r, Request::Navigate(Navigation::Jump(2))))
        );
        assert!(
            requests
                .iter()
                .any(|r| matches!(r, Request::Sort(Some((6, true)))))
        );
        assert!(requests.iter().any(|r| matches!(r, Request::Columns(7))));
        assert!(requests.iter().any(|r| matches!(
            r,
            Request::Detail {
                row: 1,
                column: 6,
                offset: 0
            }
        )));
    }
}
