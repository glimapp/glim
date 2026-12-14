use super::super::minimap::Minimap;
use crate::app::font_sizes::Size;
use crate::app::reader_jobs::{self, JobClass, Priority};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, WindowExt, h_flex,
        input::{Editor, EditorState, InputEvent},
        v_flex,
    },
    *,
};
use std::rc::Rc;

fn editor_state(
    text: &str,
    language: &'static str,
    readonly: bool,
    soft_wrap: bool,
    window: &mut Window,
    cx: &mut App,
) -> Entity<EditorState> {
    cx.new(|cx| {
        let mut state = EditorState::new(window, cx)
            .language(language)
            .auto_close(false)
            .searchable(false)
            .smart_indent(false)
            .line_number(!readonly)
            .folding(!readonly)
            .soft_wrap(soft_wrap)
            .scroll_beyond_last_line(Some(0));
        if super::lexical::supports(language) {
            state.set_highlighter_factory(
                Rc::new(|name| Some(Box::new(super::lexical::Lexical::new(name)))),
                cx,
            );
        }
        state.set_value(text.to_owned(), window, cx);
        state.set_readonly(readonly, cx);
        state
    })
}

fn editor_surface(state: &Entity<EditorState>, readonly: bool, font: Pixels, cx: &App) -> Editor {
    // Capture capabilities before the toolkit updates EditorState for its menu.
    let capabilities = state.read(cx).context_menu_capabilities();
    let editable = capabilities.is_editable();
    let copyable = capabilities.is_copyable();
    Editor::new(state)
        .text_size(font)
        .line_height(font * 1.5)
        .context_menu(move |menu, _, _| super::editor_menu(menu, editable, copyable))
        .readonly(readonly)
        .appearance(false)
        .bordered(false)
        .size_full()
}

pub(super) struct ReadOnlyText(Entity<EditorState>);
impl ReadOnlyText {
    pub(super) fn new(text: &str, soft_wrap: bool, window: &mut Window, cx: &mut App) -> Self {
        Self(editor_state(text, "plain", true, soft_wrap, window, cx))
    }

    pub(super) fn value(&self, cx: &App) -> String {
        self.0.read(cx).text().to_string()
    }
}
impl Render for ReadOnlyText {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(Size::Plain.pixels(cx))
            .line_height(Size::Plain.pixels(cx) * 1.5)
            .child(editor_surface(&self.0, true, Size::Plain.pixels(cx), cx))
    }
}

/// Source editor with document navigation and a minimap.
/// Native gutter, folding and scrollbars share the editor's layout frame.
pub(super) struct SourceReader {
    pub size: Size,
    last_font: Option<Pixels>,
    pub edit: crate::app::edit_session::EditSession,
    pub minimap: Entity<Minimap>,
    pub find: Entity<super::find::FindBar>,
    _minimap_subscription: Subscription,
}
impl SourceReader {
    pub fn new(
        text: &str,
        language: &'static str,
        readonly: bool,
        scroll: ScrollHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let state = editor_state(text, language, readonly, false, window, cx);
        let minimap = cx.new(|cx| Minimap::new(state.clone(), scroll, cx));
        let edit = crate::app::edit_session::EditSession::new(state.clone(), text, readonly, cx);
        let find = cx.new(|cx| {
            super::find::FindBar::new(super::find::Target::Editor(state.clone()), window, cx)
        });
        let map = minimap.clone();
        let subscription = cx.subscribe(&state, move |state, event, cx| {
            if matches!(event, InputEvent::Change) {
                let text = state.read(cx).text().clone();
                map.update(cx, |map, cx| map.set_text(&text, cx));
            }
        });
        Self {
            last_font: None,
            size: if language == "plain" {
                Size::Plain
            } else {
                Size::Code
            },
            edit,
            minimap,
            find,
            _minimap_subscription: subscription,
        }
    }
    pub fn is_dirty(&self) -> bool {
        self.edit.is_dirty()
    }
    pub fn mark_saved(&mut self, text: String, cx: &App) {
        self.edit.mark_saved(text, cx);
    }
    pub fn inherit(&mut self, old: &Self, cx: &mut App) {
        let offset = old.edit.editor().read(cx).scroll_offset();
        self.edit
            .editor()
            .update(cx, |s, cx| s.set_scroll_offset(offset, cx));
    }
    pub fn render(&mut self, cx: &mut App) -> AnyElement {
        self.minimap
            .update(cx, |map, cx| map.set_preview(false, cx));
        let font = self.size.pixels(cx);
        if let Some(old) = self.last_font.replace(font)
            && old != font
        {
            self.edit.editor().update(cx, |editor, cx| {
                editor.set_scroll_offset(editor.scroll_offset() * (font / old), cx);
            });
        }
        let content = h_flex()
            .size_full()
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(font)
            .line_height(font * 1.5)
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(super::controls::ToolbarTrailingInset(px(
                crate::views::minimap::MINIMAP_WIDTH,
            )))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .child(editor_surface(
                        self.edit.editor(),
                        self.edit.is_readonly() || self.edit.is_locked(),
                        font,
                        cx,
                    ))
                    // Hide the duplicate vertical rail, not the horizontal scroll track.
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .w(px(12.))
                            .bg(cx.theme().background),
                    ),
            )
            .child(
                div()
                    .w(px(crate::views::minimap::MINIMAP_WIDTH))
                    .flex_shrink_0()
                    .h_full()
                    .child(self.minimap.clone()),
            )
            .into_any_element();
        super::find::wrap(content, &self.find, crate::views::minimap::MINIMAP_WIDTH)
    }
}

struct TextDialog {
    content: TextDialogContent,
    task: Option<Task<()>>,
    sql: Option<SharedString>,
    copy_feedback: Option<Task<()>>,
}
enum TextDialogContent {
    Source(SourceReader),
    ReadOnly(Entity<ReadOnlyText>),
    Paged(Entity<super::paged::PagedReader>),
    Loading,
    Failed(String),
}
impl TextDialog {
    fn new(
        text: String,
        sql_definition: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sql = sql_definition.then(|| SharedString::from(text.as_str()));
        if text.len() <= glim_services::limits::TEXT_LINE_BYTES && !text.contains('\0') {
            let content = if sql_definition {
                TextDialogContent::ReadOnly(
                    cx.new(|cx| ReadOnlyText::new(&text, false, window, cx)),
                )
            } else {
                TextDialogContent::Source(SourceReader::new(
                    &text,
                    "plain",
                    true,
                    ScrollHandle::new(),
                    window,
                    cx,
                ))
            };
            return Self {
                content,
                task: None,
                sql,
                copy_feedback: None,
            };
        }
        let (cancel, guard) = glim_services::work::Cancellation::task();
        let work = reader_jobs::run(
            cx.background_executor().clone(),
            JobClass::Projection,
            Priority::Interactive,
            cancel,
            move |cancel| glim_services::paged::text_value(&text, cancel),
        );
        let task = cx.spawn(async move |view, cx| {
            let _guard = guard;
            let result = work.await;
            let _ = view.update(cx, |view, cx| {
                view.task = None;
                view.content = match result {
                    Ok(page) => TextDialogContent::Paged(
                        cx.new(|_| super::paged::PagedReader::text_only(page)),
                    ),
                    Err(error) => TextDialogContent::Failed(format!("{error:#}")),
                };
                cx.notify();
            });
        });
        Self {
            content: TextDialogContent::Loading,
            task: Some(task),
            sql,
            copy_feedback: None,
        }
    }

    fn copy_sql(&mut self, sql: &SharedString, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(sql.to_string()));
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
}
impl Render for TextDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &mut self.content {
            TextDialogContent::Source(source) => source.render(cx),
            TextDialogContent::ReadOnly(editor) => editor.clone().into_any_element(),
            TextDialogContent::Paged(page) => page.clone().into_any_element(),
            TextDialogContent::Loading => super::preview_loading(cx),
            TextDialogContent::Failed(error) => div().p_3().child(error.clone()).into_any_element(),
        };
        let Some(sql) = self.sql.clone() else {
            return body;
        };
        let icon = if self.copy_feedback.is_some() {
            IconName::Check
        } else {
            IconName::Copy
        };
        v_flex()
            .size_full()
            .min_h_0()
            .child(div().w_full().flex_1().min_h_0().child(body))
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .flex_shrink_0()
                    .pt_2()
                    .child(
                        crate::views::icon_button(
                            "sqlite-copy-definition",
                            icon,
                            glim_services::locale::tr("Copy SQL"),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| view.copy_sql(&sql, cx))),
                    ),
            )
            .into_any_element()
    }
}
pub(super) fn show_text_dialog(title: String, text: String, window: &mut Window, cx: &mut App) {
    open_text_dialog(title, text, false, window, cx);
}

pub(super) fn show_sql_definition(text: String, window: &mut Window, cx: &mut App) {
    open_text_dialog(
        glim_services::locale::tr("SQL definition"),
        text,
        true,
        window,
        cx,
    );
}

fn open_text_dialog(
    title: String,
    text: String,
    sql_definition: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let content = cx.new(|cx| TextDialog::new(text, sql_definition, window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(title.clone())
            .width(px(640.))
            .child(div().h(px(360.)).child(content.clone()))
    });
}

#[cfg(test)]
mod format_registry_tests {
    #[test]
    fn new_source_formats_have_compiled_grammars() {
        crate::app::languages::init();
        let registry = gpui_kit::component::highlighter::LanguageRegistry::singleton();
        for name in [
            "java",
            "go",
            "rust",
            "sql",
            "make",
            "html",
            "css",
            "c",
            "cpp",
            "python",
            "json",
            "ruby",
            "php",
            "csharp",
            "swift",
            "kotlin",
            "lua",
            "scala",
            "elixir",
            "zig",
            "graphql",
            "proto",
            "cmake",
            "astro",
            "svelte",
            "erb",
            "ejs",
            "jsdoc",
            "javascript",
            "tsx",
            "vue",
        ] {
            let grammar = registry
                .language(name)
                .expect("enabled grammar must be registered");
            assert!(grammar.language.is_some(), "{name}");
            assert!(!grammar.highlights.is_empty(), "{name}");
            let highlighter = gpui_kit::component::highlighter::SyntaxHighlighter::new(name);
            assert_eq!(
                highlighter.language().as_ref(),
                name,
                "invalid query for {name}"
            );
        }
    }
}
