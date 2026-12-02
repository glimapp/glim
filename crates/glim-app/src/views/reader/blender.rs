use super::{
    contract::ReaderView,
    surface::{ReaderSurface, SurfaceEntity},
};
use glim_core::resources::{ResourceClass, ResourceLease};
use glim_services::{blender::Thumbnail, locale::tr};
use gpui_kit::component::{ActiveTheme, v_flex};
use gpui_kit::*;
use std::sync::Arc;

pub(super) struct BlenderReader {
    version: String,
    scenes: Vec<String>,
    objects: Vec<String>,
    thumbnail: Option<(Arc<Image>, f32, f32)>,
    _memory: ResourceLease,
}

impl BlenderReader {
    pub(super) fn new(
        version: String,
        scenes: Vec<String>,
        objects: Vec<String>,
        thumbnail: Option<Thumbnail>,
    ) -> Self {
        let text_bytes = scenes
            .iter()
            .chain(&objects)
            .map(String::capacity)
            .sum::<usize>();
        let list_bytes = (scenes.capacity() + objects.capacity()) * std::mem::size_of::<String>();
        let thumbnail_bytes = thumbnail.as_ref().map_or(0, |image| {
            image.png.capacity() as u64 + u64::from(image.width) * u64::from(image.height) * 4
        });
        let memory = glim_services::resources::pool().track(
            (text_bytes + list_bytes) as u64 + thumbnail_bytes,
            ResourceClass::State,
        );
        Self {
            version,
            scenes,
            objects,
            thumbnail: thumbnail.map(|image| {
                (
                    Arc::new(Image::from_bytes(ImageFormat::Png, image.png)),
                    image.width as f32,
                    image.height as f32,
                )
            }),
            _memory: memory,
        }
    }
}

impl Render for BlenderReader {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .min_h_0()
            .child(
                v_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("Blender {}", self.version)),
                    )
                    .children(self.thumbnail.as_ref().map(|(image, width, height)| {
                        let scale = (144.0 / height).min(1.0);
                        img(image.clone())
                            .w(px(width * scale))
                            .max_w_full()
                            .h(px(height * scale))
                            .object_fit(ObjectFit::Contain)
                    })),
            )
            .child(
                uniform_list(
                    "blender-inventory",
                    self.scenes.len() + self.objects.len() + 2,
                    cx.processor(|view, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|row| {
                                let objects_header = view.scenes.len() + 1;
                                let item = div().w_full().h(px(28.)).px_4().flex().items_center();
                                let header = match row {
                                    0 => Some(("Scenes", view.scenes.len())),
                                    row if row == objects_header => {
                                        Some(("Objects", view.objects.len()))
                                    }
                                    _ => None,
                                };
                                if let Some((label, count)) = header {
                                    item.font_weight(FontWeight::SEMIBOLD)
                                        .child(format!("{} ({count})", tr(label)))
                                } else {
                                    let name = if row < objects_header {
                                        &view.scenes[row - 1]
                                    } else {
                                        &view.objects[row - objects_header - 1]
                                    };
                                    item.child(
                                        div()
                                            .w_full()
                                            .truncate()
                                            .text_color(cx.theme().foreground)
                                            .child(name.clone()),
                                    )
                                }
                            })
                            .collect()
                    }),
                )
                .flex_1()
                .min_h_0(),
            )
    }
}

impl ReaderView for SurfaceEntity<BlenderReader> {
    fn kind(&self) -> &'static str {
        "blender"
    }
    fn render(&mut self, _: &mut App) -> AnyElement {
        self.0.clone().into_any_element()
    }
}

impl ReaderSurface for SurfaceEntity<BlenderReader> {}
