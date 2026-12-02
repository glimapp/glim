use glim_services::{locale::tr, preferences};
use gpui_kit::{component::Theme, *};
use std::borrow::Cow;

pub(crate) struct FontChoice {
    pub id: &'static str,
    pub label: &'static str,
    faces: &'static [&'static [u8]],
}

static SYSTEM: FontChoice = FontChoice {
    id: "system",
    label: "Follow System",
    faces: &[],
};

// For a bundled font, the label is also its family name in the font files.
static BUNDLED: &[FontChoice] = &[
    FontChoice {
        id: "intel-one-mono",
        label: "Intel One Mono",
        faces: &[
            include_bytes!("../../../../assets/fonts/IntelOneMono-Regular.ttf"),
            include_bytes!("../../../../assets/fonts/IntelOneMono-Bold.ttf"),
            include_bytes!("../../../../assets/fonts/IntelOneMono-Italic.ttf"),
            include_bytes!("../../../../assets/fonts/IntelOneMono-BoldItalic.ttf"),
        ],
    },
    FontChoice {
        id: "jetbrains-mono",
        label: "JetBrains Mono",
        faces: &[
            include_bytes!("../../../../assets/fonts/JetBrainsMono-Regular.ttf"),
            include_bytes!("../../../../assets/fonts/JetBrainsMono-Bold.ttf"),
            include_bytes!("../../../../assets/fonts/JetBrainsMono-Italic.ttf"),
            include_bytes!("../../../../assets/fonts/JetBrainsMono-BoldItalic.ttf"),
        ],
    },
];

struct ReaderFonts {
    selected: &'static FontChoice,
    available: Vec<&'static FontChoice>,
    system_family: SharedString,
    write: Option<Task<()>>,
}

impl Global for ReaderFonts {}

pub(super) fn init(saved_id: Option<&str>, cx: &mut App) {
    let mut available = vec![&SYSTEM];
    let text_system = cx.text_system();
    for choice in BUNDLED {
        let faces = choice.faces.iter().copied().map(Cow::Borrowed).collect();
        match text_system.add_fonts(faces) {
            Ok(()) => available.push(choice),
            Err(error) => log::error!("Cannot load {}: {error:#}", choice.label),
        }
    }
    let selected = available
        .iter()
        .copied()
        .find(|choice| Some(choice.id) == saved_id)
        .unwrap_or(&SYSTEM);
    cx.set_global(ReaderFonts {
        selected,
        available,
        system_family: Theme::global(cx).mono_font_family.clone(),
        write: None,
    });
}

pub(crate) fn selected(cx: &App) -> &'static FontChoice {
    cx.global::<ReaderFonts>().selected
}

pub(crate) fn choices(cx: &App) -> impl Iterator<Item = &'static FontChoice> + '_ {
    cx.global::<ReaderFonts>().available.iter().copied()
}

pub(super) fn family(cx: &App) -> SharedString {
    let Some(fonts) = cx.try_global::<ReaderFonts>() else {
        return Theme::global(cx).mono_font_family.clone();
    };
    if fonts.selected.id == SYSTEM.id {
        fonts.system_family.clone()
    } else {
        fonts.selected.label.into()
    }
}

pub(crate) fn select(id: &'static str, cx: &mut App) {
    if super::updates::busy(cx) {
        return;
    }
    let Some(choice) = choices(cx).find(|choice| choice.id == id) else {
        return;
    };
    let fonts = cx.global_mut::<ReaderFonts>();
    fonts.selected = choice;
    let previous = fonts.write.take();
    let family = family(cx);
    Theme::update(cx, |theme| theme.mono_font_family = family);

    // Keep rapid selections in order, and retain the last write until shutdown.
    let task = cx.spawn(async move |cx| {
        if let Some(previous) = previous {
            previous.await;
        }
        let result = cx
            .background_executor()
            .spawn(async move { preferences::save_reader_font(id) })
            .await;
        if let Err(error) = result {
            log::error!("Cannot remember font: {error:#}");
            cx.update(|cx| {
                if selected(cx).id == id
                    && let Some((_, handle)) = super::OpenWorkspaces::registered(cx).last().cloned()
                {
                    let _ = handle.update(cx, |_, window, cx| {
                        drop(window.prompt(
                            PromptLevel::Warning,
                            &tr("Cannot remember font"),
                            Some(&format!("{error:#}")),
                            &[tr("OK").as_str()],
                            cx,
                        ));
                    });
                }
            });
        }
    });
    cx.global_mut::<ReaderFonts>().write = Some(task);
}

pub(super) fn take_write(cx: &mut App) -> Option<Task<()>> {
    cx.global_mut::<ReaderFonts>().write.take()
}
