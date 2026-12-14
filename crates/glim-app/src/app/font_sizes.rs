use glim_services::preferences;
use gpui_kit::{component::Theme, *};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Size {
    Interface,
    Plain,
    Code,
    Document,
    Data,
}

struct Sizes {
    values: BTreeMap<String, u8>,
    write: Option<Task<()>>,
}
impl Global for Sizes {}

pub(super) fn init(values: BTreeMap<String, u8>, cx: &mut App) {
    cx.set_global(Sizes {
        values,
        write: None,
    });
}

pub(super) fn take_write(cx: &mut App) -> Option<Task<()>> {
    cx.global_mut::<Sizes>().write.take()
}

impl Size {
    pub fn key(self) -> &'static str {
        match self {
            Self::Interface => "interface",
            Self::Plain => "plain",
            Self::Code => "code",
            Self::Document => "document",
            Self::Data => "data",
        }
    }
    pub fn default_px(self) -> u8 {
        match self {
            Self::Interface | Self::Document => 16,
            Self::Plain => 15,
            Self::Code | Self::Data => 14,
        }
    }
    pub fn bounds(self) -> (u8, u8) {
        match self {
            Self::Interface => (14, 20),
            Self::Data => (10, 24),
            _ => (10, 36),
        }
    }
    pub fn value(self, cx: &App) -> u8 {
        let (min, max) = self.bounds();
        cx.try_global::<Sizes>()
            .and_then(|s| s.values.get(self.key()).copied())
            .unwrap_or(self.default_px())
            .clamp(min, max)
    }
    pub fn pixels(self, cx: &App) -> Pixels {
        px(f32::from(self.value(cx)))
    }

    pub fn adjust(self, step: i8, cx: &mut App) {
        if super::updates::busy(cx) {
            return;
        }
        let old = self.value(cx);
        let (min, max) = self.bounds();
        let size = if step == 0 {
            self.default_px()
        } else {
            old.saturating_add_signed(step).clamp(min, max)
        };
        if old == size {
            return;
        }
        let state = cx.global_mut::<Sizes>();
        state.values.insert(self.key().to_owned(), size);
        let previous = state.write.take();
        let values = state.values.clone();
        let task = cx.spawn(async move |cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            // Coalesce key repeats and pinch gestures before touching SQLite.
            if !cx.update(|cx| cx.global::<Sizes>().values == values) {
                return;
            }
            if let Err(error) = cx
                .background_executor()
                .spawn(async move { preferences::save_font_sizes(&values) })
                .await
            {
                log::error!("Cannot remember font sizes: {error:#}");
            }
        });
        cx.global_mut::<Sizes>().write = Some(task);
        if self == Self::Interface {
            Theme::update(cx, |theme| theme.font_size = px(f32::from(size)));
        }
        cx.refresh_windows();
    }
}
