//! Application adapter for Parquet / Arrow / Feather datasets, queries and retained presentation.
mod view;
use self::view::{ColumnarView, Detail, DetailState, Navigation, Policy, Request, Status};
use super::source::ReadOnlyText;
use crate::app::reader_jobs::{self, JobClass, Priority};
use glim_services::{
    columnar::{self, Dataset, Query},
    limits,
    work::{Cancellation, scheduler::Scheduler},
};
use gpui_kit::*;
use std::{path::PathBuf, sync::Arc};

pub(super) struct ColumnarReader {
    path: PathBuf,
    active: bool,
    refresh_pending: bool,
    dataset: Option<Arc<Dataset>>,
    query: Query,
    search: String,
    scheduler: Arc<Scheduler>,
    view: Entity<ColumnarView>,
    total: Option<u64>,
    more: bool,
    error: Option<String>,
    count_error: bool,
    task: Option<Task<()>>,
    count_task: Option<Task<()>>,
    debounce: Option<Task<()>>,
    detail_task: Option<Task<()>>,
    request_subscription: Option<Subscription>,
}

impl ColumnarReader {
    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_scheduler(path, Scheduler::global().clone(), window, cx)
    }

    fn with_scheduler(
        path: PathBuf,
        scheduler: Arc<Scheduler>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let view = cx.new(|cx| {
            ColumnarView::new(
                super::host(),
                Policy {
                    page_rows: limits::COLUMNAR_PAGE_ROWS,
                    column_window: limits::COLUMNAR_COLUMN_WINDOW,
                    text_page_bytes: limits::TEXT_PAGE_BYTES as usize,
                },
                window,
                cx,
            )
        });
        let mut reader = Self {
            path,
            active: true,
            refresh_pending: false,
            dataset: None,
            query: Query {
                seconds: limits::COLUMNAR_QUERY_SECONDS,
                ..Query::default()
            },
            search: String::new(),
            scheduler,
            view,
            total: None,
            more: false,
            error: None,
            count_error: false,
            task: None,
            count_task: None,
            debounce: None,
            detail_task: None,
            request_subscription: None,
        };
        reader.bind_window(window, cx);
        reader.open_dataset(cx);
        reader
    }

    fn selected_column_names(&self) -> Vec<String> {
        let Some(dataset) = self.dataset.as_ref() else {
            return Vec::new();
        };
        self.query
            .selected_columns
            .iter()
            .filter_map(|&idx| dataset.schema.columns.get(idx).cloned())
            .collect()
    }

    fn sync(&self, cx: &mut Context<Self>) {
        let status = Status {
            selected_columns: self.query.selected_columns.clone(),
            search_column: self.query.search_column,
            page: self.query.page,
            total: self.total,
            more: self.more,
            error: self.error.clone(),
            count_error: self.count_error,
            busy: self.task.is_some(),
        };
        self.view.update(cx, |view, cx| view.set_status(status, cx));
        cx.notify();
    }

    fn clear_detail(&mut self, cx: &mut App) {
        self.detail_task = None;
        self.view.update(cx, |view, cx| {
            view.clear_detail();
            cx.notify();
        });
    }

    fn apply_search(&mut self, cx: &mut App) {
        if self.query.search == self.search {
            return;
        }
        self.query.search = self.search.clone();
        self.query.page = 0;
        self.total = None;
        self.count_error = false;
        self.clear_detail(cx);
        self.view.update(cx, |view, _| view.reset_position());
    }

    fn request(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        if !self.active && !matches!(request, Request::SearchChanged(_)) {
            return;
        }
        match request {
            Request::SearchChanged(search) => {
                self.search = search;
                if !self.active {
                    self.apply_search(cx);
                    self.sync(cx);
                    return;
                }
                self.debounce = Some(cx.spawn(async |view, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                    let _ = view.update(cx, |view, cx| {
                        view.debounce = None;
                        if !view.active {
                            return;
                        }
                        view.apply_search(cx);
                        view.query.page = 0;
                        view.reload(cx);
                    });
                }));
            }
            Request::SearchColumn(column) => {
                let valid = column.is_none_or(|idx| {
                    self.dataset
                        .as_ref()
                        .is_some_and(|ds| idx < ds.schema.columns.len())
                });
                if column != self.query.search_column && valid {
                    self.query.search_column = column;
                    self.debounce = None;
                    self.apply_search(cx);
                    self.query.page = 0;
                    self.reload(cx);
                }
            }
            Request::ToggleColumn(col_idx) => {
                let Some(dataset) = self.dataset.as_ref() else {
                    return;
                };
                if col_idx >= dataset.schema.columns.len() {
                    return;
                }
                if let Some(pos) = self
                    .query
                    .selected_columns
                    .iter()
                    .position(|&c| c == col_idx)
                {
                    if self.query.selected_columns.len() <= 1 {
                        return;
                    }
                    self.query.selected_columns.remove(pos);
                } else {
                    self.query.selected_columns.push(col_idx);
                    self.query.selected_columns.sort_unstable();
                }
                self.query.start_column = 0;
                self.clear_detail(cx);
                let names = self.selected_column_names();
                self.view.update(cx, |view, cx| view.set_columns(names, cx));
                if !self.query.search.trim().is_empty() && self.query.search_column.is_none() {
                    self.query.page = 0;
                    self.reload(cx);
                } else {
                    self.fetch_page(false, cx);
                }
            }
            Request::SelectAllColumns => {
                let Some(dataset) = self.dataset.as_ref() else {
                    return;
                };
                let all: Vec<usize> = (0..dataset.schema.columns.len()).collect();
                if self.query.selected_columns == all {
                    return;
                }
                self.query.selected_columns = all;
                self.query.start_column = 0;
                self.clear_detail(cx);
                let names = self.selected_column_names();
                self.view.update(cx, |view, cx| view.set_columns(names, cx));
                if !self.query.search.trim().is_empty() && self.query.search_column.is_none() {
                    self.query.page = 0;
                    self.reload(cx);
                } else {
                    self.fetch_page(false, cx);
                }
            }
            Request::Refresh => self.refresh(self.path.clone(), cx),
            Request::Columns(start) => {
                if start != self.query.start_column && start < self.query.selected_columns.len() {
                    self.query.start_column = start;
                    self.fetch_page(false, cx);
                }
            }
            Request::Navigate(navigation) => {
                if self.task.is_some() {
                    return;
                }
                match navigation {
                    Navigation::First => self.query.page = 0,
                    Navigation::Previous => self.query.page = self.query.page.saturating_sub(1),
                    Navigation::Next if self.more => {
                        self.query.page = self.query.page.saturating_add(1);
                    }
                    Navigation::Next => return,
                    Navigation::Last => {
                        self.query.page = self.last_page().unwrap_or(self.query.page);
                    }
                    Navigation::Jump(page) => {
                        self.query.page = page.min(
                            self.last_page()
                                .unwrap_or(usize::MAX / limits::COLUMNAR_PAGE_ROWS.max(1)),
                        );
                    }
                }
                self.load_page(cx);
            }
            Request::Retry => {
                self.query.seconds = self
                    .query
                    .seconds
                    .max(limits::COLUMNAR_QUERY_SECONDS)
                    .saturating_mul(3);
                if self.dataset.is_none() || self.error.is_some() {
                    self.refresh(self.path.clone(), cx);
                } else {
                    self.reload(cx);
                }
            }
            Request::Detail {
                row,
                row_index,
                column_slot,
                offset,
            } => self.load_value(row, row_index, column_slot, offset, window, cx),
            Request::CloseDetail => {
                self.clear_detail(cx);
                self.sync(cx);
            }
            Request::Copy(value) => cx.write_to_clipboard(ClipboardItem::new_string(value)),
        }
    }

    fn open_dataset(&mut self, cx: &mut Context<Self>) {
        self.refresh_pending = false;
        self.error = None;
        self.count_error = false;
        self.task = None;
        self.count_task = None;
        self.view.update(cx, |view, cx| view.set_loading(true, cx));
        let (cancel, guard) = Cancellation::task();
        let source = self.path.clone();
        let work = reader_jobs::run_with_scheduler(
            cx.background_executor().clone(),
            self.scheduler.clone(),
            JobClass::Projection,
            Priority::Interactive,
            cancel,
            move |cancel| columnar::open(&source, cancel),
        );
        self.task = Some(cx.spawn(async move |view, cx| {
            let _guard = guard;
            let result = work.await;
            let _ = view.update(cx, |view, cx| {
                view.task = None;
                match result {
                    Ok(dataset) => {
                        let column_count = dataset.schema.columns.len();
                        let preserve_selection = !view.query.selected_columns.is_empty()
                            && view
                                .query
                                .selected_columns
                                .iter()
                                .all(|&idx| idx < column_count);
                        if !preserve_selection {
                            view.query.selected_columns = (0..column_count).collect();
                            view.query.start_column = 0;
                        }
                        if view
                            .query
                            .search_column
                            .is_some_and(|idx| idx >= column_count)
                        {
                            view.query.search_column = None;
                        }
                        let schema = dataset.schema.clone();
                        view.dataset = Some(dataset);
                        let names = view.selected_column_names();
                        view.view.update(cx, |table, cx| {
                            table.set_schema(Some(schema));
                            table.set_columns(names, cx);
                        });
                        view.reload(cx);
                    }
                    Err(error) => {
                        view.dataset = None;
                        view.error = Some(format!("{error:#}"));
                        view.view
                            .update(cx, |table, cx| table.set_loading(false, cx));
                    }
                }
                view.sync(cx);
            });
        }));
        self.sync(cx);
    }

    pub fn bind_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.view
            .update(cx, |view, cx| view.bind_window(window, cx));
        self.request_subscription = Some(cx.subscribe_in(
            &self.view,
            window,
            |view, _, request: &Request, window, cx| {
                view.request(request.clone(), window, cx);
            },
        ));
    }

    pub fn can_move_to_window(&self) -> bool {
        true
    }

    pub fn refresh(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.path = path;
        if !self.active {
            self.refresh_pending = true;
            return;
        }
        self.clear_detail(cx);
        self.open_dataset(cx);
    }

    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.active == active {
            return;
        }
        self.active = active;
        if !active {
            self.view
                .update(cx, |view, cx| view.suspend(self.task.is_none(), cx));
            self.task = None;
            self.count_task = None;
            self.debounce = None;
            if self.detail_task.is_some() {
                self.clear_detail(cx);
            }
            self.apply_search(cx);
        } else if self.dataset.is_none() || self.refresh_pending {
            self.open_dataset(cx);
        } else {
            self.fetch_page(false, cx);
            if self.total.is_none() && !self.count_error {
                self.load_count(cx);
            }
        }
        self.sync(cx);
    }

    fn last_page(&self) -> Option<usize> {
        self.total
            .map(|n| n.saturating_sub(1) as usize / limits::COLUMNAR_PAGE_ROWS)
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.dataset.is_none() {
            return;
        }
        self.count_task = None;
        self.total = None;
        self.count_error = false;
        self.load_page(cx);
        self.load_count(cx);
    }

    fn load_count(&mut self, cx: &mut Context<Self>) {
        if !self.active {
            return;
        }
        let Some(dataset) = self.dataset.clone() else {
            return;
        };
        if self.query.search.trim().is_empty()
            && let Some(total) = dataset.schema.row_count
        {
            self.total = Some(total);
            self.sync(cx);
            return;
        }
        let query = self.query.clone();
        let (cancel, guard) = Cancellation::task();
        let work = reader_jobs::run_with_scheduler(
            cx.background_executor().clone(),
            self.scheduler.clone(),
            JobClass::Projection,
            Priority::Background,
            cancel,
            move |cancel| columnar::count_rows(&dataset, &query, cancel),
        );
        self.count_task = Some(cx.spawn(async move |view, cx| {
            let _guard = guard;
            let result = work.await;
            let _ = view.update(cx, |view, cx| {
                view.count_task = None;
                match result {
                    Ok(total) => view.total = Some(total),
                    Err(_) => view.count_error = true,
                }
                view.sync(cx);
            });
        }));
    }

    fn load_page(&mut self, cx: &mut Context<Self>) {
        self.view.update(cx, |view, _| view.reset_position());
        self.clear_detail(cx);
        self.fetch_page(true, cx);
    }

    fn fetch_page(&mut self, reset_vertical: bool, cx: &mut Context<Self>) {
        if !self.active {
            return;
        }
        let Some(dataset) = self.dataset.clone() else {
            return;
        };
        self.error = None;
        self.view
            .update(cx, |view, cx| view.begin_page(reset_vertical, cx));
        let query = self.query.clone();
        let offset = query.page.saturating_mul(limits::COLUMNAR_PAGE_ROWS);
        let (cancel, guard) = Cancellation::task();
        let work = reader_jobs::run_with_scheduler(
            cx.background_executor().clone(),
            self.scheduler.clone(),
            JobClass::Projection,
            Priority::Interactive,
            cancel,
            move |cancel| columnar::read_page(&dataset, &query, cancel),
        );
        self.task = Some(cx.spawn(async move |view, cx| {
            let _guard = guard;
            let result = work.await;
            let _ = view.update(cx, |view, cx| {
                view.task = None;
                match result {
                    Ok(page) => {
                        view.more = page.more;
                        let columns = Some(view.selected_column_names());
                        view.view
                            .update(cx, |table, cx| table.publish(page, offset, columns, cx));
                    }
                    Err(error) => {
                        view.error = Some(format!("{error:#}"));
                        view.view
                            .update(cx, |table, cx| table.set_loading(false, cx));
                    }
                }
                view.sync(cx);
            });
        }));
        self.sync(cx);
    }

    fn load_value(
        &mut self,
        row: usize,
        row_index: u64,
        column_slot: usize,
        offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .view
            .read(cx)
            .detail_already_requested(row, column_slot, offset)
        {
            return;
        }
        let Some(dataset) = self.dataset.clone() else {
            return;
        };
        let Some(&column_index) = self.query.selected_columns.get(column_slot) else {
            return;
        };
        let column_name = dataset
            .schema
            .columns
            .get(column_index)
            .cloned()
            .unwrap_or_default();
        self.view.update(cx, |table, cx| {
            table.publish_detail(Detail {
                row,
                row_index,
                column_slot,
                column_name: column_name.clone(),
                offset,
                state: DetailState::Loading,
            });
            cx.notify();
        });

        let seconds = self.query.seconds;
        let (cancel, guard) = Cancellation::task();
        let work = reader_jobs::run_with_scheduler(
            cx.background_executor().clone(),
            self.scheduler.clone(),
            JobClass::Projection,
            Priority::Interactive,
            cancel,
            move |cancel| {
                columnar::read_value(&dataset, row_index, column_index, offset, seconds, cancel)
            },
        );
        self.detail_task = Some(cx.spawn_in(window, async move |view, cx| {
            let _guard = guard;
            let result = work.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.detail_task = None;
                match result {
                    Ok((text, more)) => {
                        let content = cx.new(|cx| ReadOnlyText::new(&text, true, window, cx));
                        view.view.update(cx, |table, _| {
                            table.publish_detail(Detail {
                                row,
                                row_index,
                                column_slot,
                                column_name,
                                offset,
                                state: DetailState::Ready { content, more },
                            });
                        });
                    }
                    Err(error) => {
                        view.view.update(cx, |table, _| {
                            table.publish_detail(Detail {
                                row,
                                row_index,
                                column_slot,
                                column_name,
                                offset,
                                state: DetailState::Failed(format!("{error:#}")),
                            });
                        });
                    }
                }
                view.sync(cx);
            });
        }));
    }
}

impl Render for ColumnarReader {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.view.clone()
    }
}

impl crate::views::reader::contract::ReaderView for super::surface::SurfaceEntity<ColumnarReader> {
    fn can_find(&self, cx: &App) -> bool {
        self.read(cx).dataset.is_some()
    }
    fn find(&self, window: &mut Window, cx: &mut App) {
        let view = self.read(cx).view.clone();
        view.update(cx, |view, cx| view.show_filter(false, window, cx));
    }
    fn toggle_find(&self, window: &mut Window, cx: &mut App) {
        let view = self.read(cx).view.clone();
        view.update(cx, |view, cx| view.show_filter(true, window, cx));
    }
    fn kind(&self) -> &'static str {
        "columnar"
    }
    fn render(&mut self, _cx: &mut App) -> AnyElement {
        self.0.clone().into_any_element()
    }
    fn can_move_to_window(&self, cx: &App) -> bool {
        self.read(cx).can_move_to_window()
    }
    fn bind_window(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |view, cx| view.bind_window(window, cx));
    }
    fn set_active(&self, active: bool, cx: &mut App) {
        self.update(cx, |view, cx| view.set_active(active, cx));
    }
}

impl super::surface::ReaderSurface for super::surface::SurfaceEntity<ColumnarReader> {
    fn zoom(&self, step: i8, _: &Window, cx: &mut App) {
        super::adjust_data_size(step, cx);
    }

    fn refresh_request(
        &self,
        path: &std::path::Path,
        _force: bool,
        _cx: &App,
    ) -> Option<glim_services::documents::refresh::RefreshRequest> {
        Some(glim_services::documents::refresh::RefreshRequest::Reload(
            path.to_path_buf(),
        ))
    }
    fn refresh_in_place(
        &self,
        content: &glim_services::documents::Content,
        _on_failure: super::surface::RefreshFailureHandler,
        cx: &mut App,
    ) -> bool {
        let glim_services::documents::Content::Columnar(path) = content else {
            return false;
        };
        self.update(cx, |view, cx| view.refresh(path.clone(), cx));
        true
    }
}
