use super::Workspace;
use crate::app::actions::{CheckForUpdates, DefaultApplications, KeyboardShortcuts};
use crate::app::{font_sizes::Size as FontSize, reader_fonts};
use glim_services::preferences::Appearance;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::Button,
        h_flex,
        menu::{DropdownMenu, PopupMenuItem},
        switch::Switch,
        v_flex,
    },
    *,
};

// Keep the controls ready to restore without changing saved preferences.
const SHOW_TELEMETRY_CONTROLS: bool = false;

#[derive(Clone, Copy)]
enum PreferenceChoice {
    Theme(Appearance),
    Language(&'static str),
    Font(&'static str),
}

fn preference_picker(
    id: &'static str,
    label: &'static str,
    value: &'static str,
    options: Vec<(PreferenceChoice, &'static str)>,
    cx: &App,
) -> AnyElement {
    Button::new(id)
        .small()
        .min_w(px(110.))
        .h(px(30.))
        .border_1()
        .border_color(cx.theme().border)
        .rounded(px(8.))
        .disabled(crate::app::updates::busy(cx))
        .accessibility_label(format!(
            "{}: {}",
            glim_services::locale::tr(label),
            glim_services::locale::tr(value)
        ))
        .child(
            h_flex()
                .gap_2()
                .child(glim_services::locale::tr(value))
                .child(Icon::new(gpui_kit::assets::IconName::ChevronDown).size(px(14.))),
        )
        .dropdown_menu(move |mut menu, _, _| {
            for (choice, label) in &options {
                let choice = *choice;
                menu = menu.item(
                    PopupMenuItem::new(glim_services::locale::tr(label))
                        .checked(*label == value)
                        .on_click(move |_, _, cx| match choice {
                            PreferenceChoice::Theme(mode) => crate::app::set_appearance(mode, cx),
                            PreferenceChoice::Language(language) => {
                                crate::app::change_language(language, cx)
                            }
                            PreferenceChoice::Font(id) => reader_fonts::select(id, cx),
                        }),
                );
            }
            menu
        })
        .into_any_element()
}

impl Workspace {
    pub(super) fn settings_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let appearance = cx.global::<crate::app::AppearancePreference>().0;
        let theme = preference_picker(
            "settings-theme",
            "Theme",
            match appearance {
                Appearance::System => "Follow System",
                Appearance::Light => "Light",
                Appearance::Dark => "Dark",
            },
            vec![
                (PreferenceChoice::Theme(Appearance::System), "Follow System"),
                (PreferenceChoice::Theme(Appearance::Light), "Light"),
                (PreferenceChoice::Theme(Appearance::Dark), "Dark"),
            ],
            cx,
        );
        let languages = glim_services::locale::available();
        let current = cx.global::<crate::app::LanguagePreference>().0.as_str();
        let label = languages
            .iter()
            .find(|(code, _)| *code == current)
            .map_or("Follow System", |(_, name)| *name);
        let mut options = vec![(PreferenceChoice::Language("system"), "Follow System")];
        options.extend(
            languages
                .into_iter()
                .map(|(code, name)| (PreferenceChoice::Language(code), name)),
        );
        let language = preference_picker("settings-language", "Language", label, options, cx);
        let font = preference_picker(
            "settings-font",
            "Font",
            reader_fonts::selected(cx).label,
            reader_fonts::choices(cx)
                .map(|choice| (PreferenceChoice::Font(choice.id), choice.label))
                .collect(),
            cx,
        );
        let action_button = |id: &'static str, label: &'static str| {
            Button::new(id)
                .small()
                .min_w(px(110.))
                .h(px(30.))
                .border_1()
                .border_color(cx.theme().border)
                .rounded(px(8.))
                .disabled(crate::app::updates::busy(cx))
                .label(glim_services::locale::tr(label))
        };
        let associations = action_button("settings-file-types", "Manage…")
            .accessibility_label(glim_services::locale::tr("Default File Types…"))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(DefaultApplications), cx))
            .into_any_element();
        let finder = action_button("settings-finder", "Manage…")
            .accessibility_label(glim_services::locale::tr("Finder Integration"))
            .on_click(|_, _, cx| crate::app::finder_integration::manage(cx))
            .into_any_element();
        let connections = action_button("settings-ssh", "Manage…")
            .accessibility_label(glim_services::locale::tr("SSH Connections"))
            .on_click(
                cx.listener(|view, _, window, cx| view.show_remote(None, true, false, window, cx)),
            )
            .into_any_element();
        let updates = action_button("settings-updates", crate::app::updates::check_label(cx))
            .disabled(crate::app::updates::busy(cx))
            .accessibility_label(glim_services::locale::tr("Check for Updates…"))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(CheckForUpdates), cx))
            .into_any_element();
        let shortcuts = action_button("settings-shortcuts", "View…")
            .accessibility_label(glim_services::locale::tr("Keyboard Shortcuts…"))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(KeyboardShortcuts), cx))
            .into_any_element();
        let row = |label, detail, control| {
            crate::views::settings_controls::settings_row(label, detail, control, cx)
        };
        let group = || crate::views::settings_controls::settings_group(cx);
        let divider = || div().w_full().h(px(1.)).bg(cx.theme().border);
        let heading = |label: &'static str| {
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(glim_services::locale::tr(label))
        };
        let information = |label: &'static str, value: String| {
            h_flex()
                .w_full()
                .gap_4()
                .text_sm()
                .child(
                    div()
                        .flex_1()
                        .text_color(cx.theme().muted_foreground)
                        .child(glim_services::locale::tr(label)),
                )
                .child(div().child(value))
        };
        let local_build = env!("GLIM_BUILD_CHANNEL") == "local";
        let version = if local_build {
            format!(
                "{} · {}",
                glim_core::VERSION,
                glim_services::locale::tr("Local build")
            )
        } else {
            glim_core::VERSION.to_owned()
        };
        let mut about = group().py_2().child(information("Version", version));
        if local_build {
            about = about.child(information(
                "Built",
                env!("GLIM_BUILD_TIMESTAMP").to_owned(),
            ));
            if !env!("GLIM_BUILD_HASH").is_empty() {
                let mut revision = env!("GLIM_BUILD_HASH").to_owned();
                if env!("GLIM_BUILD_DIRTY") == "true" {
                    revision.push_str(" · ");
                    revision.push_str(&glim_services::locale::tr("Modified"));
                }
                about = about.child(information("Commit", revision));
            }
        }
        div()
            .id("workspace-settings-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex().w_full().items_center().px_6().py_6().child(
                    v_flex()
                        .w_full()
                        .max_w(px(560.))
                        .gap_3()
                        .child(heading("General"))
                        .child(
                            group()
                                .child(row("Theme", "", theme))
                                .child(divider())
                                .child(row("Font", "For code and other monospaced text.", font))
                                .child(divider())
                                .child(row("Language", "", language)),
                        )
                        .child(heading("Files").mt_3())
                        .child(
                            group()
                                .child(row(
                                    "Default File Types…",
                                    "Choose which file types open in Glim.",
                                    associations,
                                ))
                                .child(divider())
                                .child(row(
                                    "Finder Integration",
                                    "Open folders as workspaces from the Finder context menu.",
                                    finder,
                                ))
                                .child(divider())
                                .child(row(
                                    "SSH Connections",
                                    "Manage saved SSH connections.",
                                    connections,
                                )),
                        )
                        .child(heading("Font sizes").mt_3())
                        .child(
                            group().children(
                                [
                                    (FontSize::Interface, "Interface"),
                                    (FontSize::Plain, "Plain text and logs"),
                                    (FontSize::Code, "Source code"),
                                    (FontSize::Document, "Markdown and documents"),
                                    (FontSize::Data, "Tables, trees and lists"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(i, (size, label))| {
                                    v_flex()
                                        .w_full()
                                        .when(i > 0, |v| v.child(divider()))
                                        .child(row(label, "", size_controls(size, label, cx)))
                                }),
                            ),
                        )
                        .child(heading("Application").mt_3())
                        .child(
                            group()
                                .child(row("Check for Updates…", "", updates))
                                .child(divider())
                                .child(row("Keyboard Shortcuts…", "", shortcuts)),
                        )
                        .child(self.integrations.clone())
                        .when(SHOW_TELEMETRY_CONTROLS, |view| {
                            view.child(telemetry_controls(cx))
                        })
                        .child(heading("About").mt_3())
                        .child(about),
                ),
            )
            .into_any_element()
    }
}

fn size_controls(size: FontSize, label: &'static str, cx: &App) -> AnyElement {
    use glim_services::locale::tr;
    let value = size.value(cx);
    let (min, max) = size.bounds();
    let button = |step: i8, title: String, action: &str, disabled: bool| {
        let hint = format!("{} · {} · {}", tr(label), title, tr(action));
        Button::new((size.key(), (step + 1) as usize))
            .small()
            .label(title)
            .disabled(disabled || crate::app::updates::busy(cx))
            .accessibility_label(hint.clone())
            .tooltip(hint)
            .on_click(move |_, _, cx| size.adjust(step, cx))
    };
    h_flex()
        .gap_1()
        .child(button(-1, "−".into(), "Zoom out", value == min))
        .child(button(
            0,
            format!("{value} px"),
            "Reset font size",
            value == size.default_px(),
        ))
        .child(button(1, "+".into(), "Zoom in", value == max))
        .into_any_element()
}

fn telemetry_controls(cx: &App) -> impl IntoElement {
    use crate::views::settings_controls::{settings_group, settings_row};
    let telemetry = cx.global::<crate::app::telemetry::Telemetry>();
    let consent = telemetry.consent;
    let usage = Switch::new("settings-usage-statistics")
        .small()
        .checked(consent.usage)
        .accessibility_label(glim_services::locale::tr("Usage statistics"))
        .on_click(|enabled, _, cx| crate::app::telemetry::set_usage(*enabled, cx))
        .into_any_element();
    let diagnostics = Switch::new("settings-error-diagnostics")
        .small()
        .checked(consent.diagnostics)
        .accessibility_label(glim_services::locale::tr("Error diagnostics"))
        .on_click(|enabled, _, cx| crate::app::telemetry::set_diagnostics(*enabled, cx))
        .into_any_element();
    let privacy_status = h_flex()
        .w_full()
        .gap_2()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .when(telemetry.persistence_error, |row| {
            row.child(div().flex_1().min_w(px(0.)).child(glim_services::locale::tr(
                    "Could not save privacy settings. Your choices apply only until Glim quits."
                ))).child(Button::new("retry-privacy-save")
                    .small()
                    .label(glim_services::locale::tr("Retry"))
                    .on_click(|_, _, cx| crate::app::telemetry::persist(cx)))
        })
        .when(telemetry.saving, |row| {
            row.child(glim_services::locale::tr("Saving…"))
        });

    v_flex()
        .w_full()
        .gap_3()
        .mt_3()
        .child(div().text_xs().text_color(cx.theme().muted_foreground)
            .child(glim_services::locale::tr("Help improve Glim")))
        .child(settings_group(cx)
            .child(settings_row("Error diagnostics", "Help the developer find failures and fix crashes. Sends sanitized error types, application source locations and version information.", diagnostics, cx))
            .child(div().w_full().h(px(1.)).bg(cx.theme().border))
            .child(settings_row("Usage statistics", "Help measure active installations and improve frequently used formats and features. A random installation ID links usage across sessions.", usage, cx)))
        .child(div().text_xs().text_color(cx.theme().muted_foreground).child(glim_services::locale::tr(
            "Each option is independent. Turning both off stops usage and diagnostic reports. Document contents, filenames and paths are never included."
        )))
        .when(telemetry.persistence_error || telemetry.saving, |view| view.child(privacy_status))
}
