use super::Workspace;
use glim_services::{content_search::Match, limits, locale::tr};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Icon, Selectable, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        h_flex,
        input::Input,
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SearchScope {
    All,
    Paths,
    Content,
}

pub(super) enum SearchResult {
    File(PathBuf),
    Content(Match),
}

impl SearchResult {
    pub(super) fn path(&self) -> &Path {
        match self {
            Self::File(path) => path,
            Self::Content(hit) => &hit.path,
        }
    }

    pub(super) fn relocate(&mut self, source: &Path, destination: &Path, invalidate_content: bool) {
        let path = crate::app::file_move::relocated_path(self.path(), source, destination);
        if invalidate_content || path != self.path() {
            *self = Self::File(path);
        }
    }

    fn row(&self) -> (&Path, Option<&Match>) {
        match self {
            Self::File(path) => (path, None),
            Self::Content(hit) => (&hit.path, Some(hit)),
        }
    }
}

fn highlighted_match(
    text: String,
    query: &str,
    case_sensitive: bool,
    style: HighlightStyle,
) -> StyledText {
    if query.is_empty() {
        return StyledText::new(text);
    }
    let folded = (!case_sensitive).then(|| text.to_lowercase());
    let source = folded.as_deref().unwrap_or(&text);
    let mut ranges: Vec<_> = query
        .split_whitespace()
        .flat_map(|term| source.match_indices(term))
        .map(|(start, matched)| start..start + matched.len())
        .collect();
    if ranges.is_empty() {
        return StyledText::new(text);
    }
    if let Some(folded) = folded {
        // Map folded byte offsets back to the original UTF-8 boundaries.
        let mut folded_offset = 0;
        let mut boundaries: Vec<_> = text
            .char_indices()
            .map(|(offset, ch)| {
                let boundary = (folded_offset, offset);
                folded_offset += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
                boundary
            })
            .collect();
        boundaries.push((folded.len(), text.len()));
        for range in &mut ranges {
            let first = boundaries.partition_point(|&(offset, _)| offset <= range.start) - 1;
            let last = boundaries.partition_point(|&(offset, _)| offset < range.end);
            *range = boundaries[first].1..boundaries[last].1;
        }
    }
    ranges.sort_unstable_by_key(|range| range.start);
    let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(previous) = merged
            .last_mut()
            .filter(|previous| previous.end >= range.start)
        {
            previous.end = previous.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    StyledText::new(text).with_highlights(merged.into_iter().map(|range| (range, style)))
}

fn match_context(snippet: &str, query: &str) -> String {
    if let Some(found) = query
        .split_whitespace()
        .filter_map(|term| snippet.find(term))
        .min()
        && let Some((start, _)) = snippet[..found].char_indices().rev().nth(23)
        && start > 0
    {
        return format!("…{}", &snippet[start..]);
    }
    snippet.to_owned()
}

#[cfg(test)]
mod tests {
    use super::{Match, Path, SearchResult};

    fn hit(path: &str, line: u64, offset: u64) -> SearchResult {
        SearchResult::Content(Match {
            path: path.into(),
            line,
            offset,
            snippet: format!("match {line}"),
        })
    }

    #[test]
    fn removing_a_path_keeps_each_remaining_occurrence_with_its_offset() {
        let mut results = vec![
            hit("alpha.txt", 2, 7),
            hit("beta.txt", 8, 51),
            hit("beta.txt", 9, 67),
        ];
        results.retain(|result| !result.path().starts_with("alpha.txt"));
        let occurrences = results
            .iter()
            .map(|result| {
                let (path, hit) = result.row();
                let hit = hit.unwrap();
                (path, hit.line, hit.offset, hit.snippet.as_str())
            })
            .collect::<Vec<_>>();
        assert_eq!(
            occurrences,
            [
                (Path::new("beta.txt"), 8, 51, "match 8"),
                (Path::new("beta.txt"), 9, 67, "match 9"),
            ]
        );
    }

    #[test]
    fn relocating_a_search_result_can_keep_the_path_and_drop_stale_locations() {
        let mut result = hit("current/beta.txt", 8, 51);
        result.relocate(Path::new("other"), Path::new("outside"), false);
        assert_eq!(result.row().1.unwrap().offset, 51);
        result.relocate(Path::new("current"), Path::new("moved"), true);
        assert!(matches!(result.row(), (path, None) if path == Path::new("moved/beta.txt")));
    }
}

impl Workspace {
    pub(super) fn cancel_search_tasks(&mut self) {
        self.search_task = None;
        self.search_content_task = None;
        self.search_loading = false;
        self.search_content_loading = false;
    }

    pub(super) fn replace_search_results(
        &mut self,
        content: bool,
        results: impl IntoIterator<Item = SearchResult>,
    ) {
        let selected = self.search_results.get(self.search_selected).map(|result| {
            let (path, hit) = result.row();
            (path.to_path_buf(), hit.map(|hit| hit.offset))
        });
        self.search_results
            .retain(|result| result.row().1.is_some() != content);
        if content {
            self.search_results.extend(results);
        } else {
            self.search_results.splice(..0, results);
        }
        let previous = self.search_selected;
        self.search_selected = selected
            .and_then(|(selected_path, selected_offset)| {
                self.search_results.iter().position(|result| {
                    let (path, hit) = result.row();
                    path == selected_path && hit.map(|hit| hit.offset) == selected_offset
                })
            })
            .unwrap_or(previous.min(self.search_results.len().saturating_sub(1)));
        if self.search_selected != previous {
            self.search_scroll.scroll_to_item(self.search_selected);
        }
    }

    fn search_pending(&self) -> bool {
        self.search_loading || self.search_content_loading
    }

    fn search_failure(&self) -> Option<&SharedString> {
        self.search_error
            .as_ref()
            .or(self.search_content_error.as_ref())
    }

    pub(super) fn load_content_search(
        &mut self,
        query: String,
        debounce: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search_content_loading = true;
        let roots = self.roots.clone();
        let remote = self.remote.clone();
        let offset = self.search_offset;
        let (cancel, guard) = glim_services::work::Cancellation::task();
        self.search_content_task = Some(cx.spawn_in(window, async move |view, cx| {
            let _guard = guard;
            if debounce {
                cx.background_executor()
                    .timer(Duration::from_millis(limits::WORKSPACE_SEARCH_DEBOUNCE_MS))
                    .await;
            }
            let started = std::time::Instant::now();
            let storage = if remote.is_some() { "ssh" } else { "local" };
            let result = crate::app::reader_jobs::run(
                cx.background_executor().clone(),
                crate::app::reader_jobs::JobClass::ContentSearch,
                crate::app::reader_jobs::Priority::Interactive,
                cancel,
                move |cancel| match remote {
                    Some(remote) => remote.search_content(&roots, &query, offset, cancel),
                    None => glim_services::content_search::search(&roots, &query, offset, cancel),
                },
            )
            .await;
            glim_services::telemetry::result_with(
                "workspace_search_completed",
                None,
                started,
                &result,
                [
                    ("search_mode", glim_services::telemetry::text("content")),
                    ("storage", glim_services::telemetry::text(storage)),
                    ("semantic", glim_services::telemetry::text("outcome")),
                    (
                        "result_count",
                        glim_services::telemetry::number(
                            result.as_ref().map_or(0, |page| page.matches.len()) as u64,
                        ),
                    ),
                    ("offset", glim_services::telemetry::number(offset as u64)),
                ],
            );
            let _ = view.update(cx, |view, cx| {
                view.search_content_loading = false;
                match result {
                    Ok(page) => {
                        view.replace_search_results(
                            true,
                            page.matches.into_iter().map(SearchResult::Content),
                        );
                        view.search_content_more = page.more;
                        view.search_content_error = page.warning.map(Into::into);
                    }
                    Err(error) => view.search_content_error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn watch_search_index_progress(
        &mut self,
        progress: Arc<glim_services::remote::SearchIndexProgress>,
        cx: &mut Context<Self>,
    ) {
        self.remote_index_progress_task = Some(cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(limits::REMOTE_SEARCH_POLL_MS))
                    .await;
                let files = progress.files();
                let cached_ready = progress.cache_ready();
                if !view
                    .update(cx, |view, cx| {
                        if cached_ready && !view.search_index_ready {
                            view.search_index_ready = true;
                            view.search_indexing = false;
                            cx.notify();
                        }
                        if let Some(files) = files
                            && (!view.search_indexing || view.search_indexed_files != Some(files))
                        {
                            view.search_indexing = true;
                            view.search_index_ready = false;
                            view.search_indexed_files = Some(files);
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        }));
    }

    fn search_is_scanning(&self) -> bool {
        self.search_indexing
            || (self.search_visible
                && self.search_partial
                && !self.search_index_ready
                && self.search_index_error.is_none()
                && self.search_error.is_none())
    }

    fn search_status(&self, cx: &App) -> Option<String> {
        if self.search_content_loading {
            return Some(tr("Searching file contents…"));
        }
        if self.search_content_error.is_some() {
            return Some(tr("Content search is incomplete"));
        }
        if self.search_scope == SearchScope::Content
            && !self.search.read(cx).value().trim().is_empty()
        {
            return Some(tr("Case-sensitive · Text files"));
        }
        if self.search_indexing {
            Some(self.search_indexed_files.map_or_else(
                || tr("Preparing file index…"),
                |count| {
                    tr("Indexing files: {count} scanned").replace("{count}", &count.to_string())
                },
            ))
        } else if self.search_error.is_some() {
            Some(tr("Remote search is incomplete"))
        } else if self.search_index_error.is_some() {
            Some(tr("File index will retry automatically"))
        } else if self.search_is_scanning() {
            Some(tr("Scanning remote files…"))
        } else if self.search_loading {
            Some(tr("Searching files…"))
        } else if self.search_index_ready {
            Some(self.search_indexed_files.map_or_else(
                || tr("File index is ready"),
                |count| tr("File index: {count} files").replace("{count}", &count.to_string()),
            ))
        } else {
            None
        }
    }

    pub(super) fn search_button(&self, cx: &mut Context<Self>) -> Button {
        let hint_bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::default()));
        let painted_bounds = hint_bounds.clone();
        let scanning = self.search_is_scanning() || self.search_pending();
        let mut label = format!("{} · ⌘K", tr("Search workspace files"));
        if let Some(status) = self.search_status(cx) {
            label.push('\n');
            label.push_str(&status);
        }
        let color = crate::views::accent(cx);
        let icon = div()
            .relative()
            .size(px(16.))
            .flex_shrink_0()
            .child(Icon::new(IconName::Search).size(px(16.)))
            .when(scanning, |icon| {
                icon.child(div().absolute().inset_0().size(px(16.)).with_animation(
                    "workspace-search-progress",
                    Animation::new(Duration::from_millis(1200)).repeat(),
                    move |this, phase| {
                        this.child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, _, window, _| {
                                    // The existing 24-unit search icon has its lens at (11, 11).
                                    let unit = bounds.size.width / 24.;
                                    let center = bounds.origin + point(unit * 11., unit * 11.);
                                    let radius = unit * 6.;
                                    let angle =
                                        phase * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                                    let edge = |angle: f32| {
                                        center + point(radius * angle.cos(), radius * angle.sin())
                                    };
                                    let mut sector = PathBuilder::fill();
                                    sector.move_to(center);
                                    sector.line_to(edge(angle));
                                    sector.arc_to(
                                        point(radius, radius),
                                        px(0.),
                                        false,
                                        true,
                                        edge(angle + std::f32::consts::FRAC_PI_2),
                                    );
                                    sector.close();
                                    if let Ok(path) = sector.build() {
                                        window.paint_path(path, color);
                                    }
                                },
                            )
                            .size(px(16.)),
                        )
                    },
                ))
            });
        Button::new("workspace-search")
            .custom(
                ButtonCustomVariant::new(cx)
                    .hover(cx.theme().foreground.opacity(0.05))
                    .active(cx.theme().foreground.opacity(0.09)),
            )
            .small()
            .w(px(28.))
            .h(px(28.))
            .p_0()
            .flex_shrink_0()
            .rounded(px(7.))
            .child(icon)
            .child(
                canvas(
                    move |bounds, _, _| painted_bounds.set(bounds),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .accessibility_label(label.clone())
            .on_hover(cx.listener(move |view, hovered: &bool, window, _| {
                if *hovered && !view.search_visible {
                    view.path_hint
                        .show(&label, "", false, hint_bounds.get(), window);
                } else {
                    view.path_hint.hide_for("", hint_bounds.get());
                }
            }))
            .selected(self.search_visible)
            .on_click(cx.listener(|view, _, window, cx| view.show_search(window, cx)))
    }

    pub(super) fn start_remote_search_index(
        &mut self,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.roots.is_empty() {
            self.remote_index_task = None;
            self.remote_index_progress_task = None;
            self.remote_index_scope = None;
            self.search_indexing = false;
            self.search_index_ready = false;
            self.search_indexed_files = None;
            self.search_index_error = None;
            return;
        }
        let Some(remote) = self.remote.clone() else {
            return;
        };
        let roots = self.roots.clone();
        let scope = remote.search_scope(&roots);
        if !force
            && self.remote_index_task.is_some()
            && self.remote_index_scope.as_ref() == Some(&scope)
        {
            return;
        }
        self.remote_index_task = None;
        self.remote_index_progress_task = None;
        self.remote_index_scope = Some(scope);
        self.search_indexing = true;
        self.search_indexed_files = None;
        self.search_index_ready = false;
        self.search_index_error = None;
        self.search_error = None;
        let (cancel, guard) = glim_services::work::Cancellation::task();
        self.remote_index_task = Some(cx.spawn_in(window, async move |view, cx| {
            let _guard = guard;
            let mut force = force;
            let mut failures: u32 = 0;
            loop {
                let progress = Arc::new(glim_services::remote::SearchIndexProgress::default());
                if view
                    .update(cx, |view, cx| {
                        view.watch_search_index_progress(progress.clone(), cx);
                    })
                    .is_err()
                {
                    break;
                }
                let worker = remote.clone();
                let roots = roots.clone();
                let worker_progress = progress.clone();
                let result = crate::app::reader_jobs::run(
                    cx.background_executor().clone(),
                    crate::app::reader_jobs::JobClass::RemoteSearch,
                    crate::app::reader_jobs::Priority::Background,
                    cancel.clone(),
                    move |cancel| {
                        worker.refresh_search_index(&roots, force, cancel, &worker_progress)
                    },
                )
                .await;
                let busy = matches!(result, Ok(glim_services::remote::SearchIndexUpdate::Busy));
                failures = if result.is_err() {
                    failures.saturating_add(1)
                } else {
                    0
                };
                if view
                    .update(cx, |view, cx| {
                        view.search_indexing = busy && !view.search_index_ready;
                        view.remote_index_progress_task = None;
                        if !busy {
                            view.search_indexed_files = progress.files();
                            view.search_index_ready = matches!(
                                result,
                                Ok(glim_services::remote::SearchIndexUpdate::Ready(_))
                            );
                            let previous_error = view.search_index_error.take();
                            if view.search_error == previous_error {
                                view.search_error = None;
                            }
                            let warning = match &result {
                                Ok(
                                    glim_services::remote::SearchIndexUpdate::Ready(warning)
                                    | glim_services::remote::SearchIndexUpdate::Pending(warning),
                                ) => warning.clone(),
                                Err(error) => Some(format!("{error:#}")),
                                _ => None,
                            };
                            if let Some(warning) = warning {
                                let message: SharedString = warning.into();
                                view.search_index_error = Some(message);
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
                if !busy {
                    force = false;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(if failures > 0 {
                        glim_services::remote::search_retry_delay(failures)
                    } else if busy {
                        limits::REMOTE_SEARCH_POLL_MS
                    } else {
                        limits::REMOTE_SEARCH_DIRECTORY_POLL_MS
                    }))
                    .await;
            }
        }));
        cx.notify();
    }

    fn retry_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.record_workspace_action("retry_search", []);
        self.start_remote_search_index(true, window, cx);
        self.search_files(window, cx);
    }

    pub(super) fn show_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.remote_dialog.is_some() {
            return;
        }
        if !self.search_visible {
            self.record_workspace_action("open_search", []);
            self.search_previous_focus = window.focused(cx);
            self.path_hint.hide();
            self.search_visible = true;
            self.start_remote_search_index(false, window, cx);
            self.search_files(window, cx);
        }
        self.search.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub(super) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.search_visible {
            return;
        }
        self.record_workspace_action(
            "close_search",
            [("semantic", glim_services::telemetry::text("state_change"))],
        );
        self.search_visible = false;
        self.cancel_search_tasks();
        self.search_error = None;
        self.search_content_error = None;
        self.search_results.clear();
        self.search_offset = 0;
        self.search_more = false;
        self.search_content_more = false;
        if let Some(focus) = self.search_previous_focus.take() {
            window.focus(&focus, cx);
        } else {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn search_rows(&self, cx: &App) -> Vec<(&Path, Option<&Match>)> {
        if !self.search.read(cx).value().trim().is_empty() {
            return self.search_results.iter().map(SearchResult::row).collect();
        }
        let mut seen = HashSet::new();
        self.history
            .iter()
            .rev()
            .map(|target| &target.path)
            .chain(
                self.tabs
                    .iter()
                    .rev()
                    .filter(|reader| reader.document.draft_directory.is_none())
                    .map(|reader| &reader.document.path),
            )
            .filter(|path| seen.insert(path.as_path()))
            .take(limits::WORKSPACE_SEARCH_RESULTS)
            .map(|path| (path.as_path(), None))
            .collect()
    }

    fn open_search_result(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.search_rows(cx);
        let Some(&(path, hit)) = rows.get(index) else {
            return;
        };
        let path = path.to_path_buf();
        let location = hit.map(|hit| hit.offset);
        self.record_workspace_action(
            "open_search_result",
            [
                (
                    "result_kind",
                    glim_services::telemetry::text(if location.is_some() {
                        "content"
                    } else if self.search.read(cx).value().trim().is_empty() {
                        "recent"
                    } else {
                        "filename"
                    }),
                ),
                (
                    "result_position",
                    glim_services::telemetry::number(index as u64 + 1),
                ),
            ],
        );
        self.close_search(window, cx);
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.explorer_visible = true;
        self.sidebar_window_width = 0.;
        self.pending_search_location = location.map(|offset| (path.clone(), offset));
        self.open_path(path, window, cx);
        self.reveal_search_location(window, cx);
    }

    pub(crate) fn reveal_content_at(
        &mut self,
        path: &std::path::Path,
        offset: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_search_location = Some((path.to_path_buf(), offset));
        self.reveal_search_location(window, cx);
    }

    pub(super) fn reveal_search_location(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, offset)) = &self.pending_search_location else {
            return;
        };
        let Some(index) = self
            .active
            .filter(|index| self.tabs[*index].document.path == *path)
        else {
            return;
        };
        self.tabs[index].reveal_content_offset(*offset, window, cx);
        self.pending_search_location = None;
    }

    pub(super) fn search_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input_focused = self.search.read(cx).focus_handle(cx).is_focused(window);
        if input_focused
            && self.search.update(cx, |input, cx| {
                input.marked_text_range(window, cx).is_some()
            })
        {
            return;
        }
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            self.close_search(window, cx);
            cx.stop_propagation();
            return;
        }
        if !input_focused || event.keystroke.modifiers.modified() {
            return;
        }
        let results = self.search_rows(cx).len();
        match key {
            "up" | "down" if results != 0 => {
                self.search_selected = if key == "up" {
                    self.search_selected.saturating_sub(1)
                } else {
                    (self.search_selected + 1).min(results - 1)
                };
                self.search_scroll.scroll_to_item(self.search_selected);
                cx.stop_propagation();
                cx.notify();
            }
            "enter" => {
                self.open_search_result(self.search_selected, window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    pub(super) fn search_dialog(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.search_rows(cx);
        let input = self.search.read(cx).value();
        let query = input.trim();
        let empty_query = query.is_empty();
        let path_query = query.to_lowercase();
        let path_color = crate::views::accent(cx);
        let highlight = HighlightStyle {
            color: Some(cx.theme().foreground),
            background_color: Some(path_color.opacity(0.25)),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let icon_button = |id, icon, label| {
            Button::new(id)
                .small()
                .w(px(28.))
                .h(px(28.))
                .flex_shrink_0()
                .icon(Icon::new(icon).size(px(16.)))
                .accessibility_label(label)
                .ghost()
        };
        let path_scope = self.search_scope != SearchScope::Content;
        let pending = self.search_pending();
        let more = self.search_more || self.search_content_more;
        let owner = cx.entity().downgrade();
        let mut list = v_flex()
            .id("workspace-search-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.search_scroll)
            .px_2()
            .py_2();

        if let Some(error) = self
            .search_failure()
            .filter(|_| rows.is_empty() && !empty_query && !pending)
        {
            let detail = error.clone();
            list = list.child(
                v_flex()
                    .p_3()
                    .gap_3()
                    .child(div().text_sm().child(tr("Search failed")))
                    .child(div().text_sm().whitespace_normal().child(error.clone()))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("search-retry")
                                    .small()
                                    .label(tr("Retry"))
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.retry_search(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("search-copy-error")
                                    .small()
                                    .ghost()
                                    .label(tr("Copy error"))
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            detail.to_string(),
                                        ))
                                    }),
                            ),
                    ),
            );
        } else if rows.is_empty() {
            let message =
                if self.search_loading || (path_scope && self.search_indexing && !empty_query) {
                    "Searching files…"
                } else if self.search_content_loading {
                    "Searching file contents…"
                } else if path_scope && self.search_index_error.is_some() && !empty_query {
                    "No matches in cached files. Indexing will retry automatically."
                } else if empty_query {
                    "No recently opened files"
                } else {
                    "No matching files"
                };
            list = list.child(
                v_flex()
                    .p_3()
                    .gap_3()
                    .child(
                        div()
                            .id("workspace-search-status")
                            .role(Role::Status)
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(tr(message)),
                    )
                    .when(empty_query && self.roots.is_empty(), |view| {
                        view.child(
                            Button::new("search-open-folder")
                                .small()
                                .label(tr("Open folder"))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.close_search(window, cx);
                                    view.choose_path(true, window, cx);
                                })),
                        )
                    }),
            );
        } else {
            list = list.children(rows.into_iter().enumerate().map(|(index, (path, hit))| {
                let mut name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned();
                let parent = path.parent().unwrap_or(path);
                let root = self
                    .roots
                    .iter()
                    .filter(|root| path.starts_with(root))
                    .max_by_key(|root| root.components().count());
                let location = root
                    .and_then(|root| root.parent())
                    .and_then(|base| parent.strip_prefix(base).ok())
                    .unwrap_or(parent)
                    .to_string_lossy()
                    .into_owned();
                if let Some(hit) = hit {
                    name = format!("{name}:{}", hit.line);
                }
                let path_query = if hit.is_none() { &path_query } else { "" };
                Button::new(("workspace-search-result", index))
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .hover(cx.theme().secondary)
                            .active(cx.theme().secondary),
                    )
                    .small()
                    .w_full()
                    .h(px(if hit.is_some() { 66. } else { 48. }))
                    .flex_shrink_0()
                    .px_3()
                    .rounded(px(8.))
                    .when(index == self.search_selected, |row| {
                        row.bg(crate::views::selection_background(cx))
                    })
                    .accessibility_label(format!("{} {}", tr("Open"), path.display()))
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_3()
                            .child(crate::views::file_icons::file_icon(path, cx))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().truncate().text_sm().child(highlighted_match(
                                        name, path_query, false, highlight,
                                    )))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_xs()
                                            .text_color(path_color)
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(highlighted_match(
                                                location, path_query, false, highlight,
                                            )),
                                    )
                                    .when_some(hit, |column, hit| {
                                        column.child(div().truncate().text_xs().child(
                                            highlighted_match(
                                                match_context(&hit.snippet, query),
                                                query,
                                                true,
                                                highlight,
                                            ),
                                        ))
                                    }),
                            ),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_search_result(index, window, cx)
                    }))
            }));
        }

        gpui_kit::base::Dialog::new(cx)
            .focus_handle(self.search_focus.clone())
            .on_ok(|_, _, _| false)
            .request_close(move |_, window, cx| {
                let _ = owner.update(cx, |view, cx| view.close_search(window, cx));
            })
            .backdrop(div().size_full().bg(cx.theme().overlay))
            .popup(
                v_flex()
                    .id("workspace-search-dialog")
                    .w(px(680.))
                    .max_w((window.viewport_size().width - px(32.)).max(px(0.)))
                    .h(px(420.))
                    .max_h((window.viewport_size().height - px(48.)).max(px(0.)))
                    .rounded(px(16.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().background)
                    .shadow_lg()
                    .occlude()
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .p_3()
                            .gap_2()
                            .border_b_1()
                            .border_color(cx.theme().border)
                            .child(
                                Input::new(&self.search)
                                    .h(px(36.))
                                    .text_size(px(16.))
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .flex_1()
                                    .min_w_0(),
                            )
                            .child(
                                icon_button("search-close", IconName::X, tr("Close")).on_click(
                                    cx.listener(|view, _, window, cx| {
                                        view.close_search(window, cx)
                                    }),
                                ),
                            ),
                    )
                    .child(
                        h_flex()
                            .id("workspace-search-scope")
                            .flex_shrink_0()
                            .px_3()
                            .py_1()
                            .gap_1()
                            .border_b_1()
                            .border_color(cx.theme().border)
                            .children(
                                [
                                    (SearchScope::All, "All results"),
                                    (SearchScope::Paths, "File paths"),
                                    (SearchScope::Content, "File contents"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(index, (scope, label))| {
                                    Button::new(("search-scope", index))
                                        .small()
                                        .ghost()
                                        .selected(self.search_scope == scope)
                                        .label(tr(label))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            if view.search_scope != scope {
                                                view.search_scope = scope;
                                                view.search_files(window, cx);
                                            }
                                            view.search
                                                .update(cx, |input, cx| input.focus(window, cx));
                                        }))
                                }),
                            ),
                    )
                    .child(list)
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .h(px(40.))
                            .px_4()
                            .gap_2()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .min_w_0()
                                    .truncate()
                                    .child(
                                        self.search_status(cx).unwrap_or_else(|| {
                                            tr("↑↓ Select · ↵ Open · Esc Close")
                                        }),
                                    ),
                            )
                            .when(self.remote.is_some() || !empty_query, |footer| {
                                footer.child(
                                    icon_button(
                                        "refresh-remote-search",
                                        IconName::RefreshCw,
                                        self.search_failure()
                                            .or(self.search_index_error.as_ref())
                                            .map(|error| format!("{}: {error}", tr("Retry")))
                                            .unwrap_or_else(|| tr("Refresh file search")),
                                    )
                                    .on_click(cx.listener(
                                        |view, _, window, cx| view.retry_search(window, cx),
                                    )),
                                )
                            })
                            .when(self.search_offset > 0 || more, |footer| {
                                footer
                                    .child(
                                        icon_button(
                                            "search-previous",
                                            IconName::ChevronLeft,
                                            tr("Previous"),
                                        )
                                        .disabled(self.search_offset == 0 || pending)
                                        .on_click(
                                            cx.listener(|view, _, window, cx| {
                                                view.search_offset =
                                                    view.search_offset.saturating_sub(
                                                        limits::WORKSPACE_SEARCH_RESULTS,
                                                    );
                                                view.load_search_page(window, cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        icon_button(
                                            "search-next",
                                            IconName::ChevronRight,
                                            tr("Next page"),
                                        )
                                        .disabled(!more || pending)
                                        .on_click(
                                            cx.listener(|view, _, window, cx| {
                                                view.search_offset =
                                                    view.search_offset.saturating_add(
                                                        limits::WORKSPACE_SEARCH_RESULTS,
                                                    );
                                                view.load_search_page(window, cx);
                                            }),
                                        ),
                                    )
                            }),
                    ),
            )
            .into_any_element()
    }
}
