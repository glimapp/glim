use super::{Page, Workspace};
use glim_core::RecentWorkspace;
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        h_flex,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use std::collections::HashSet;

const COLLAPSED_WORKSPACE_FONT_SIZE: f32 = 14.;
const COLLAPSED_WORKSPACE_TEXT_PADDING: f32 = 4.;

fn workspace_list_height(count: usize) -> f32 {
    (count as f32 * (super::WORKSPACE_ROW_HEIGHT + 4.) - 4.).max(0.)
}

fn workspace_abbreviation(title: &str, used: &mut HashSet<String>) -> String {
    let mut words = title
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty());
    let mut first_word = words
        .next()
        .unwrap_or_default()
        .chars()
        .flat_map(char::to_uppercase);
    let initial = first_word.next().unwrap_or('W');

    // Prefer characters from the next word so shared prefixes stay recognizable.
    let suffixes = words
        .flat_map(str::chars)
        .flat_map(char::to_uppercase)
        .chain(first_word)
        .chain('A'..='Z')
        .chain('0'..='9');
    for suffix in suffixes {
        let abbreviation = String::from_iter([initial, suffix]);
        if used.insert(abbreviation.clone()) {
            return abbreviation;
        }
    }

    let mut number = 1;
    loop {
        let abbreviation = format!("{number:02}");
        if used.insert(abbreviation.clone()) {
            return abbreviation;
        }
        number += 1;
    }
}

struct PinnedWorkspaceList {
    viewport: AnyElement,
    current: Option<(usize, AnyElement)>,
    scroll: ScrollHandle,
}

impl IntoElement for PinnedWorkspaceList {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for PinnedWorkspaceList {
    type RequestLayoutState = ();
    type PrepaintState = Option<Bounds<Pixels>>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.viewport.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.viewport.prepaint(window, cx);
        let viewport = self.scroll.bounds();
        let (index, current) = self.current.as_mut()?;
        let item = self.scroll.bounds_for_item(*index)?;
        // Keep the original slot in the list while clamping only the current
        // row's visible position, so scrolling does not rearrange the list.
        let origin = point(
            item.left(),
            (item.top() + self.scroll.offset().y).max(viewport.top()),
        );
        window.with_content_mask(Some(ContentMask { bounds: viewport }), |window| {
            current.prepaint_as_root(
                origin,
                size(item.size.width, px(super::WORKSPACE_ROW_HEIGHT)).into(),
                window,
                cx,
            );
        });
        Some(viewport)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        viewport: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.viewport.paint(window, cx);
        if let Some((_, current)) = self.current.as_mut()
            && let Some(bounds) = *viewport
        {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                current.paint(window, cx);
            });
        }
    }
}

impl Workspace {
    pub(in crate::views) fn show_context_menu(
        &mut self,
        items: Vec<crate::views::native_menu_bridge::MenuItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
        selected: impl FnOnce(&mut Self, usize, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.context_menu_task = None;
        let Some(menu) = crate::views::native_menu_bridge::NativeMenu::with_items(&items, window)
        else {
            return;
        };
        self.context_menu_task = Some(cx.spawn_in(window, async move |view, cx| {
            let index = menu.choose(cx).await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.context_menu_task = None;
                if let Some(index) = index {
                    selected(view, index, window, cx);
                }
            });
        }));
    }
    pub(crate) fn workspace_descriptor(&self) -> RecentWorkspace {
        RecentWorkspace {
            id: self.recent_id.clone(),
            folders: self.restoring_roots.as_ref().unwrap_or(&self.roots).clone(),
            name: self.workspace_name.clone(),
        }
    }

    pub(crate) fn open_workspace_path(
        &mut self,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.page = Page::Document;
        self.open_path(path, window, cx);
    }

    pub(crate) fn suspend_workspace(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.remote_folder_task = None;
        self.reader_toolbar
            .update(Bounds::default(), b"[]", false, true, window);
        self.search_visible = false;
        self.cancel_search_tasks();
        self.search_previous_focus = None;
        self.set_file_fullscreen(false, window);
        self.flush_usage();
        for reader in &self.tabs {
            reader.deactivate(cx);
        }
    }

    pub(crate) fn resume_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.changes
            .update(cx, |git, cx| git.resume_worktree_list(cx));
        self.sidebar_window_width = 0.;
        self.explorer_container_width = 0.;
        if self.roots.is_empty()
            && self.workspace_name.is_none()
            && self.tabs.is_empty()
            && !self.loading
            && self.remote.is_none()
            && self.remote_restore.is_none()
        {
            self.show_home(window, cx);
        } else {
            self.page = Page::Document;
            window.focus(&self.focus, cx);
        }
        self.reveal_active_file(cx);
        let workspace = cx.entity().downgrade();
        // Session restoration reads the window host after its selection update ends.
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |view, cx| {
                if view.is_visible_workspace(cx) {
                    view.resume_remote_connection(window, cx);
                }
            });
        });
        cx.notify();
    }

    pub(crate) fn is_visible_workspace(&self, cx: &App) -> bool {
        self.workspace_window
            .as_ref()
            .and_then(|host| host.upgrade())
            .is_none_or(|host| {
                host.read(cx)
                    .slots
                    .get(host.read(cx).active)
                    .is_some_and(|slot| slot.workspace.id == self.recent_id)
            })
    }

    pub(super) fn sync_workspace(&self, cx: &mut Context<Self>) {
        let workspace = self.workspace_descriptor();
        let entity_id = cx.entity_id();
        if let Some(host) = self.workspace_window.clone() {
            cx.defer(move |cx| {
                let _ = host.update(cx, |host, cx| {
                    if let Some(index) = host
                        .slots
                        .iter()
                        .position(|slot| slot.view.entity_id() == entity_id)
                    {
                        let previous = &host.slots[index].workspace;
                        let reveal = index == host.active
                            && previous.folders.is_empty()
                            && previous.name.is_none()
                            && (!workspace.folders.is_empty() || workspace.name.is_some());
                        host.slots[index].workspace = workspace.clone();
                        if reveal {
                            host.reveal_navigation();
                        }
                    }
                    host.remember_window(cx);
                    cx.notify();
                });
            });
        }
    }

    pub(super) fn open_worktree_workspace(
        &mut self,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folders = vec![path.clone()];
        let id = if let Some(remote) = &self.remote {
            let id = glim_services::remote::workspace_id(&remote.connection.id, &folders);
            cx.global_mut::<crate::app::remote::Connections>()
                .catalog
                .workspaces
                .insert(
                    id.clone(),
                    glim_services::remote::RemoteWorkspace {
                        connection: remote.connection.id.clone(),
                        roots: folders.clone(),
                    },
                );
            crate::app::remote::persist(cx);
            id
        } else {
            format!("worktree-{}", path.display())
        };
        let recent = cx
            .try_global::<crate::app::RecentWorkspaces>()
            .and_then(|recent| {
                recent.0.iter().find(|item| {
                    item.id == id
                        || (self.remote.is_none()
                            && !glim_services::remote::is_remote_id(&item.id)
                            && item.folders == folders)
                })
            })
            .cloned()
            .unwrap_or(RecentWorkspace {
                id,
                folders,
                name: None,
            });
        self.open_recent_here(recent, window, cx);
    }

    pub(crate) fn open_recent_here(
        &mut self,
        workspace: RecentWorkspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::app::updates::busy(cx) {
            return;
        }
        if let Some(host) = self.workspace_window.clone() {
            self.record_workspace_action("open_recent_workspace", []);
            window.defer(cx, move |window, cx| {
                let _ = host.update(cx, |host, cx| host.open(workspace, window, cx));
            });
        }
    }

    pub(crate) fn inherit_navigation(&mut self, source: &Entity<Self>, cx: &mut Context<Self>) {
        let source = source.read(cx);
        self.sidebar_visible = source.sidebar_visible;
        self.explorer_visible = source.explorer_visible;
        self.sidebar_ratio = source.sidebar_ratio;
        self.explorer_ratio = source.explorer_ratio;
    }

    pub(super) fn select_workspace(&self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(host) = self.workspace_window.clone() {
            if id != self.recent_id || self.page == Page::Start {
                self.record_workspace_action("select_workspace", []);
            }
            window.defer(cx, move |window, cx| {
                let _ = host.update(cx, |host, cx| {
                    host.select(&id, window, cx);
                });
            });
        }
    }

    pub(super) fn collapsed_workspace_navigation(
        &self,
        outline: &super::layout::WorkspaceOutline,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let slots = self
            .workspace_window
            .as_ref()
            .and_then(|host| host.upgrade())
            .map(|host| {
                host.read(cx)
                    .slots
                    .iter()
                    .filter(|slot| {
                        !slot.workspace.folders.is_empty() || slot.workspace.name.is_some()
                    })
                    .map(|slot| slot.workspace.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let scroll = self
            .workspace_window
            .as_ref()
            .and_then(|host| host.upgrade())
            .map(|host| host.read(cx).navigation_scroll.clone())
            .unwrap_or_default();
        let count = slots.len();
        let mut pinned = None;
        let mut abbreviations = HashSet::with_capacity(count);
        let list = v_flex()
            .id("collapsed-workspaces")
            .min_h_0()
            .flex_1()
            .w_full()
            .items_center()
            .gap_1()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .children(slots.into_iter().enumerate().map(|(index, workspace)| {
                let selected = self.page != Page::Start && workspace.id == self.recent_id;
                let id = workspace.id.clone();
                let title = workspace.title();
                let background = if selected {
                    crate::views::workspace_background(cx)
                } else {
                    cx.theme().sidebar
                };
                let row = Button::new(SharedString::from(format!(
                    "collapsed-workspace-{}",
                    workspace.id
                )))
                .custom(
                    ButtonCustomVariant::new(cx)
                        .color(background)
                        .foreground(if selected {
                            crate::views::accent(cx)
                        } else {
                            cx.theme().foreground
                        })
                        .hover(background)
                        .active(background),
                )
                .bg(background)
                .w(px(super::COLLAPSED_WORKSPACE_ROW_WIDTH))
                .h(px(super::WORKSPACE_ROW_HEIGHT))
                .p_0()
                .px(px(COLLAPSED_WORKSPACE_TEXT_PADDING))
                .flex_shrink_0()
                .rounded(px(7.))
                .when(selected && self.explorer_visible, |button| {
                    button.rounded_tr(px(0.)).rounded_br(px(0.))
                })
                .toggled(selected)
                .child(
                    div()
                        .w_full()
                        .text_center()
                        .font_family(cx.theme().font_family.clone())
                        .text_size(cx.theme().font_size * (COLLAPSED_WORKSPACE_FONT_SIZE / 16.))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap()
                        .child(workspace_abbreviation(&title, &mut abbreviations)),
                )
                .tooltip(title.clone())
                .accessibility_label(title)
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.select_workspace(id.clone(), window, cx)
                }))
                .map(|button| {
                    div()
                        .relative()
                        .w(px(super::COLLAPSED_WORKSPACE_ROW_WIDTH))
                        .h(px(super::WORKSPACE_ROW_HEIGHT))
                        .flex_shrink_0()
                        .when(selected, |view| view.child(outline.row_marker()))
                        .child(button)
                })
                .into_any_element();
                if selected {
                    pinned = Some((index, self.pinned_workspace_row(row, &scroll, cx)));
                    div()
                        .w(px(super::COLLAPSED_WORKSPACE_ROW_WIDTH))
                        .h(px(super::WORKSPACE_ROW_HEIGHT))
                        .flex_shrink_0()
                        .into_any_element()
                } else {
                    row
                }
            }))
            .max_h(px(workspace_list_height(count)))
            .into_any_element();
        v_flex()
            .w_full()
            .min_h_0()
            .flex_1()
            .items_center()
            .gap_1()
            .child(PinnedWorkspaceList {
                viewport: list,
                current: pinned,
                scroll,
            })
            .when(count > 0, |view| {
                view.child(self.open_workspace_button(true, cx))
            })
            .into_any_element()
    }

    fn open_workspace_button(&self, collapsed: bool, cx: &mut Context<Self>) -> Button {
        let label = glim_services::locale::tr("Open Workspace…");
        Button::new("sidebar-open-workspace")
            .custom(
                ButtonCustomVariant::new(cx)
                    .color(cx.theme().sidebar)
                    .foreground(cx.theme().foreground)
                    .hover(cx.theme().foreground.opacity(0.06))
                    .active(cx.theme().foreground.opacity(0.10)),
            )
            .bg(cx.theme().sidebar)
            .h(px(super::WORKSPACE_ROW_HEIGHT))
            .flex_shrink_0()
            .rounded(px(6.))
            .disabled(self.picking || crate::app::updates::busy(cx))
            .accessibility_label(label.clone())
            .when(collapsed, |button| {
                button
                    .w(px(super::COLLAPSED_WORKSPACE_ROW_WIDTH))
                    .p_0()
                    .tooltip(label.clone())
            })
            .when(!collapsed, |button| button.w_full().px_3().justify_start())
            .child(
                h_flex()
                    .gap_3()
                    .min_w_0()
                    .when(!collapsed, |row| row.w_full())
                    .child(
                        Icon::new(gpui_kit::assets::IconName::FolderOpen)
                            .size(px(16.))
                            .flex_shrink_0(),
                    )
                    .when(!collapsed, |row| {
                        row.child(div().flex_1().min_w_0().truncate().child(label))
                    }),
            )
            .on_click(cx.listener(|view, _, window, cx| view.choose_path(true, window, cx)))
    }

    fn pinned_workspace_row(
        &self,
        row: AnyElement,
        scroll: &ScrollHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scroll = scroll.clone();
        div()
            .id("pinned-workspace-row")
            .size_full()
            .occlude()
            .child(row)
            .on_scroll_wheel(cx.listener(move |_, event: &ScrollWheelEvent, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height());
                scroll.set_offset(point(
                    px(0.),
                    (scroll.offset().y + delta.y).clamp(-scroll.max_offset().y.max(px(0.)), px(0.)),
                ));
                cx.stop_propagation();
                cx.notify();
            }))
            .into_any_element()
    }

    pub(super) fn begin_workspace_rename(
        &mut self,
        workspace: RecentWorkspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace_rename = None;
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(workspace.title(), window, cx);
            state
        });
        let subscription = cx.subscribe_in(&input, window, |view, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                view.finish_workspace_rename(window, cx);
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.workspace_rename = Some((workspace.id, input, subscription));
        cx.notify();
    }

    fn finish_workspace_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, input, _)) = self.workspace_rename.take() else {
            return;
        };
        let name = input.read(cx).value().trim().to_owned();
        if !name.is_empty() {
            self.record_workspace_action("rename_workspace", []);
            if id == self.recent_id {
                self.workspace_name = Some(name);
                self.remember_current_workspace(cx);
            } else if let Some(host) = self.workspace_window.clone() {
                window.defer(cx, move |_, cx| {
                    let _ = host.update(cx, |host, cx| {
                        if let Some(slot) = host.slots.iter().find(|slot| slot.workspace.id == id) {
                            slot.view.update(cx, |view, cx| {
                                view.workspace_name = Some(name);
                                view.remember_current_workspace(cx);
                            });
                        }
                    });
                });
            }
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn remember_current_workspace(&mut self, cx: &mut Context<Self>) {
        self.remember_remote(cx);
        if self.workspace_name.is_none() {
            self.workspace_name = cx
                .try_global::<crate::app::RecentWorkspaces>()
                .and_then(|history| {
                    history.0.iter().find(|workspace| {
                        workspace.id == self.recent_id
                            || (!glim_services::remote::is_remote_id(&self.recent_id)
                                && !glim_services::remote::is_remote_id(&workspace.id)
                                && workspace.folders == self.roots)
                    })
                })
                .and_then(|workspace| workspace.name.clone());
        }
        self.sync_workspace(cx);
        self.remember_session(cx);
        crate::app::remember_named_workspace(self.workspace_descriptor(), cx);
    }

    fn workspace_navigation_row(
        &self,
        workspace: RecentWorkspace,
        restoring: bool,
        outline: &super::layout::WorkspaceOutline,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some((id, input, _)) = &self.workspace_rename
            && *id == workspace.id
        {
            return div()
                .flex()
                .items_center()
                .w_full()
                .h(px(super::WORKSPACE_ROW_HEIGHT))
                .flex_shrink_0()
                .child(
                    Input::new(input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .bg(cx.theme().background)
                        .rounded(px(6.))
                        .h(px(super::WORKSPACE_ROW_HEIGHT))
                        .aria_label(glim_services::locale::tr("Rename Workspace…")),
                )
                .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        view.workspace_rename = None;
                        window.focus(&view.focus, cx);
                        cx.notify();
                    }
                }))
                .into_any_element();
        }
        let selected = self.page != Page::Start && self.recent_id == workspace.id;
        let background = if selected {
            crate::views::workspace_background(cx)
        } else {
            cx.theme().sidebar
        };
        let id = workspace.id.clone();
        let close_id = workspace.id.clone();
        let title = workspace.title();
        let rename = workspace.clone();
        let weak = cx.entity().downgrade();
        let hover_group = SharedString::from(format!("workspace-row-{}", workspace.id));
        let hover_background = if selected {
            background
        } else {
            background.blend(cx.theme().foreground.opacity(0.06))
        };
        h_flex()
            .id(hover_group.clone())
            .h(px(super::WORKSPACE_ROW_HEIGHT))
            .flex_shrink_0()
            .relative()
            .when(selected, |view| view.child(outline.row_marker()))
            .group(hover_group.clone())
            .w_full()
            .min_w_0()
            .items_center()
            .rounded(px(6.))
            .when(selected && self.explorer_visible, |view| {
                view.rounded_tr(px(0.)).rounded_br(px(0.))
            })
            .bg(background)
            .hover(|view| view.bg(hover_background))
            .child(
                Button::new(SharedString::from(format!("workspace-{}", workspace.id)))
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .color(cx.theme().transparent)
                            .foreground(cx.theme().foreground)
                            .hover(cx.theme().transparent)
                            .active(if selected {
                                cx.theme().transparent
                            } else {
                                background.blend(cx.theme().foreground.opacity(0.10))
                            }),
                    )
                    .flex_1()
                    .min_w_0()
                    .h(px(super::WORKSPACE_ROW_HEIGHT))
                    .px_3()
                    .justify_start()
                    .bg(cx.theme().transparent)
                    .font_weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .rounded(px(6.))
                    .when(selected && self.explorer_visible, |button| {
                        button.rounded_tr(px(0.)).rounded_br(px(0.))
                    })
                    .accessibility_label(title.clone())
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_3()
                            .child(if restoring {
                                crate::views::loading_icon(
                                    SharedString::from(format!(
                                        "workspace-loading-{}",
                                        workspace.id
                                    )),
                                    px(16.),
                                    glim_services::locale::tr("Loading…"),
                                    cx,
                                )
                            } else if glim_services::remote::is_remote_id(&workspace.id) {
                                crate::views::connection_icon(
                                    SharedString::from(format!(
                                        "workspace-status-{}",
                                        workspace.id
                                    )),
                                    crate::app::remote::workspace_is_connected(&workspace.id, cx),
                                    px(16.),
                                    cx,
                                )
                            } else {
                                Icon::new(gpui_kit::assets::IconName::PanelsTopLeft)
                                    .size(px(16.))
                                    .flex_shrink_0()
                                    .when(selected, |icon| {
                                        icon.text_color(crate::views::accent(cx))
                                    })
                                    .into_any_element()
                            })
                            .child(div().flex_1().min_w_0().truncate().child(title)),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.select_workspace(id.clone(), window, cx)
                    })),
            )
            .child(
                h_flex()
                    .absolute()
                    .right(px(4.))
                    .top(px((super::WORKSPACE_ROW_HEIGHT - 28.) / 2.))
                    .h(px(28.))
                    .rounded(px(6.))
                    .bg(hover_background)
                    .invisible()
                    .group_hover(hover_group, |view| view.visible())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(selected && !self.explorer_visible, |row| {
                        row.child(self.file_tree_toggle(cx))
                    })
                    .child(
                        Button::new(SharedString::from(format!(
                            "close-workspace-{}",
                            workspace.id
                        )))
                        .custom(
                            ButtonCustomVariant::new(cx)
                                .color(cx.theme().transparent)
                                .foreground(cx.theme().muted_foreground)
                                .hover(background.blend(cx.theme().foreground.opacity(0.12)))
                                .active(background.blend(cx.theme().foreground.opacity(0.10))),
                        )
                        .small()
                        .w(px(28.))
                        .h(px(28.))
                        .rounded(px(6.))
                        .bg(cx.theme().transparent)
                        .icon(Icon::new(gpui_kit::assets::IconName::X).size(px(16.)))
                        .accessibility_label(glim_services::locale::tr("Close Workspace"))
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                cx.stop_propagation();
                                view.path_hint.hide();
                                if let Some(host) = view.workspace_window.clone() {
                                    let id = close_id.clone();
                                    window.defer(cx, move |window, cx| {
                                        let _ = host.update(cx, |host, cx| {
                                            host.request_workspace_close(&id, window, cx)
                                        });
                                    });
                                }
                            },
                        )),
                    ),
            )
            .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                cx.stop_propagation();
                let rename = rename.clone();
                let _ = weak.update(cx, |view, cx| {
                    view.show_context_menu(
                        vec![crate::views::native_menu_bridge::MenuItem::new(
                            glim_services::locale::tr("Rename Workspace…"),
                        )],
                        window,
                        cx,
                        move |view, _, window, cx| view.begin_workspace_rename(rename, window, cx),
                    );
                });
            })
            .into_any_element()
    }

    pub(super) fn workspace_navigation(
        &self,
        outline: &super::layout::WorkspaceOutline,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let slots = self
            .workspace_window
            .as_ref()
            .and_then(|host| host.upgrade())
            .map(|host| {
                host.read(cx)
                    .slots
                    .iter()
                    .filter(|slot| {
                        !slot.workspace.folders.is_empty() || slot.workspace.name.is_some()
                    })
                    .map(|slot| {
                        // The current entity is already borrowed by render.
                        let view = if slot.view.entity_id() == cx.entity_id() {
                            self
                        } else {
                            slot.view.read(cx)
                        };
                        (
                            slot.workspace.clone(),
                            view.loading && view.pending_open_path().is_none(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let scroll = self
            .workspace_window
            .as_ref()
            .and_then(|host| host.upgrade())
            .map(|host| host.read(cx).navigation_scroll.clone())
            .unwrap_or_default();
        let fade_scroll = scroll.clone();
        let edge_color = cx.theme().sidebar;
        let indicator_color = cx.theme().muted_foreground.opacity(0.60);
        let shadow_color = cx.theme().foreground.opacity(0.045);
        let count = slots.len();
        let joined_tree = self.page != Page::Start && self.explorer_visible;
        let mut pinned = None;
        let list = v_flex()
            .id("workspace-navigation")
            .w_full()
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .gap_1()
            .children(
                slots
                    .into_iter()
                    .enumerate()
                    .map(|(index, (workspace, restoring))| {
                        let selected = self.page != Page::Start && self.recent_id == workspace.id;
                        let row = self.workspace_navigation_row(workspace, restoring, outline, cx);
                        if selected {
                            pinned = Some((index, self.pinned_workspace_row(row, &scroll, cx)));
                            div()
                                .w_full()
                                .h(px(super::WORKSPACE_ROW_HEIGHT))
                                .flex_shrink_0()
                                .into_any_element()
                        } else if joined_tree {
                            div()
                                .w_full()
                                .h(px(super::WORKSPACE_ROW_HEIGHT))
                                .flex_shrink_0()
                                .pr_1()
                                .child(row)
                                .into_any_element()
                        } else {
                            row
                        }
                    }),
            );
        let viewport = v_flex()
            .relative()
            .w_full()
            .min_h_0()
            .flex_1()
            .max_h(px(workspace_list_height(count)))
            .overflow_hidden()
            .child(list)
            .child(
                canvas(
                    move |_, _, _| {},
                    move |bounds, _, window, _| {
                        let offset = -fade_scroll.offset().y;
                        let remaining = fade_scroll.max_offset().y - offset;
                        let height = px(18.).min(bounds.size.height / 2.);
                        for (visible, top) in
                            [(offset > px(0.5), true), (remaining > px(0.5), false)]
                        {
                            if !visible {
                                continue;
                            }
                            let origin = if top {
                                bounds.origin
                            } else {
                                point(bounds.origin.x, bounds.bottom() - height)
                            };
                            window.paint_quad(
                                fill(
                                    Bounds::new(origin, size(bounds.size.width, height)),
                                    linear_gradient(
                                        if top { 180. } else { 0. },
                                        linear_color_stop(edge_color.opacity(0.95), 0.),
                                        linear_color_stop(edge_color.opacity(0.), 1.),
                                    ),
                                )
                                .corner_radii(px(6.)),
                            );
                            window.paint_quad(
                                fill(
                                    Bounds::new(origin, size(bounds.size.width, height)),
                                    linear_gradient(
                                        if top { 180. } else { 0. },
                                        linear_color_stop(shadow_color, 0.),
                                        linear_color_stop(shadow_color.opacity(0.), 1.),
                                    ),
                                )
                                .corner_radii(px(6.)),
                            );
                            let center = point(bounds.center().x, origin.y + height / 2.);
                            let direction = if top { -1. } else { 1. };
                            let mut arrow = PathBuilder::stroke(px(1.4));
                            arrow.move_to(center + point(px(-4.), px(-2. * direction)));
                            arrow.line_to(center + point(px(0.), px(2. * direction)));
                            arrow.line_to(center + point(px(4.), px(-2. * direction)));
                            if let Ok(arrow) = arrow.build() {
                                window.paint_path(arrow, indicator_color);
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .into_any_element();
        v_flex()
            .w_full()
            .min_h_0()
            .flex_1()
            .gap_1()
            .when(!joined_tree, |view| view.pr_2())
            .child(PinnedWorkspaceList {
                viewport,
                current: pinned,
                scroll,
            })
            .when(count > 0, |view| {
                view.child(
                    div()
                        .flex_shrink_0()
                        .when(joined_tree, |view| view.pr_2())
                        .child(self.open_workspace_button(false, cx)),
                )
            })
            .into_any_element()
    }
}
