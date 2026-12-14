use super::{Document, DocumentKind, Reader};
use crate::app::font_sizes;
use gpui_kit::{
    Context, IntoElement, ListOffset, ParentElement, Render, Styled, TestAppContext,
    VisualTestContext, Window, div, point, px,
};
use std::sync::Arc;

struct DocumentView(Reader);
impl Render for DocumentView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(580.))
            .h(px(320.))
            .child(self.0.render_content(Arc::new(|_, _, _, _| {}), cx))
    }
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

fn sizes(cx: &mut VisualTestContext, code: u8, document: u8) {
    cx.update(|_, cx| {
        font_sizes::init(
            [("code".into(), code), ("document".into(), document)].into(),
            cx,
        );
        cx.refresh_windows();
    });
    draw(cx);
}

#[gpui_kit::test]
fn zoom_preserves_source_selection_position_and_saved_state(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let text = "let a = 1;\n".repeat(500);
    let (root, cx) = cx.add_window_view(|window, cx| {
        DocumentView(Reader::new(
            Document {
                path: "/tmp/zoom-test.rs".into(),
                kind: DocumentKind::Text,
                text: text.clone(),
            },
            window,
            cx,
        ))
    });
    draw(cx);
    let editor = root.read_with(cx, |v, _| v.0.source().unwrap().edit.editor().clone());
    editor.update(cx, |e, cx| {
        e.set_selected_range(1104..1105, cx);
        e.set_scroll_offset(point(px(0.), -px(2100.)), cx);
    });
    draw(cx);
    let before = editor.read_with(cx, |e, _| (e.line_height().unwrap(), e.scroll_offset().y));
    assert!(before.1 < -px(1000.));
    sizes(cx, 28, 16);
    editor.read_with(cx, |e, _| {
        assert_eq!(e.line_height().unwrap(), before.0 * 2.);
        assert!((e.scroll_offset().y - before.1 * 2.).abs() < px(2.));
        assert_eq!(e.selected_range(), 1104..1105);
        assert_eq!(e.text().to_string(), text);
    });
    root.read_with(cx, |v, _| assert!(!v.0.is_dirty()));
}

#[gpui_kit::test]
fn zoom_markdown_fences_reflow_and_keep_top_block(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let text = ("~~~rust\n".to_owned() + &"let a = 1;\n".repeat(10) + "~~~\n\n").repeat(40);
    let (root, cx) = cx.add_window_view(|window, cx| {
        DocumentView(Reader::new(
            Document {
                path: "/tmp/zoom-test.md".into(),
                kind: DocumentKind::Markdown,
                text,
            },
            window,
            cx,
        ))
    });
    draw(cx);
    let list = root.read_with(cx, |v, cx| {
        v.0.preview_text_state()
            .unwrap()
            .read(cx)
            .list_state()
            .clone()
    });
    let original = list.max_offset_for_scrollbar().y;
    assert!(original > px(1000.));
    list.scroll_to(ListOffset {
        item_ix: 12,
        offset_in_item: px(20.),
    });
    draw(cx);
    let top = list.logical_scroll_top();
    assert_eq!(top.item_ix, 12);
    sizes(cx, 14, 32);
    assert!(list.max_offset_for_scrollbar().y > original * 1.5);
    assert_eq!(list.logical_scroll_top().item_ix, top.item_ix);
    sizes(cx, 28, 32);
    assert_eq!(list.logical_scroll_top().item_ix, top.item_ix);
}

#[gpui_kit::test]
fn zoom_preserves_wrapped_source_line(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let text = ("lorem ipsum dolor sit amet ".repeat(8) + "\n").repeat(300);
    let (root, cx) = cx.add_window_view(|window, cx| {
        let reader = Reader::new(
            Document {
                path: "/tmp/zoom-wrap.rs".into(),
                kind: DocumentKind::Text,
                text,
            },
            window,
            cx,
        );
        reader
            .source()
            .unwrap()
            .edit
            .editor()
            .update(cx, |e, cx| e.set_soft_wrap(true, window, cx));
        DocumentView(reader)
    });
    draw(cx);
    let editor = root.read_with(cx, |v, _| v.0.source().unwrap().edit.editor().clone());
    editor.update(cx, |e, cx| {
        e.set_scroll_offset(point(px(0.), -px(4200.)), cx)
    });
    draw(cx);
    let top = |cx: &mut VisualTestContext| {
        editor.read_with(cx, |e, _| e.visible_row_range().unwrap().start)
    };
    let before = top(cx);
    assert!(before > 10);
    sizes(cx, 28, 16);
    assert_eq!(top(cx), before);
    sizes(cx, 14, 16);
    assert_eq!(top(cx), before);
}
