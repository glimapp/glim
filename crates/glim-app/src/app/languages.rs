//! Fill grammar resources omitted by the pinned toolkit, without replacing its parsers.
use gpui_kit::component::highlighter::LanguageRegistry;

pub fn init() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let registry = LanguageRegistry::singleton();
        for (name, highlights) in [
            ("cpp", include_str!("../../../../assets/highlights/cpp.scm")),
            ("json", include_str!("../../../../assets/highlights/json.scm")),
            ("csharp", include_str!("../../../../assets/highlights/csharp.scm")),
            ("swift", include_str!("../../../../assets/highlights/swift.scm")),
            ("graphql", include_str!("../../../../assets/highlights/graphql.scm")),
            ("proto", include_str!("../../../../assets/highlights/proto.scm")),
            ("cmake", include_str!("../../../../assets/highlights/cmake.scm")),
        ] {
            if let Some(mut config) = registry.language(name) {
                config.highlights = highlights.to_owned().into();
                registry.register(name, &config);
            }
        }
        if let Some(mut go) = registry.language("go") {
            go.highlights = go.highlights.replace("@variable.member", "@property").into();
            registry.register("go", &go);
        }
        for (name, highlights) in [
            ("rust", include_str!("../../../../assets/highlights/rust.scm")),
            ("python", include_str!("../../../../assets/highlights/python.scm")),
            ("java", include_str!("../../../../assets/highlights/java.scm")),
        ] {
            if let Some(mut config) = registry.language(name) {
                config.highlights = format!("{highlights}\n{}", config.highlights).into();
                registry.register(name, &config);
            }
        }
        if let Some(mut css) = registry.language("css") {
            let extra = include_str!("../../../../assets/highlights/css.scm");
            css.highlights = format!("{extra}\n{}", css.highlights).into();
            registry.register("css", &css);
        }
        let jsx = include_str!("../../../../assets/highlights/jsx.scm");
        let builtins = include_str!("../../../../assets/highlights/javascript-builtins.scm");
        if let Some(mut typescript) = registry.language("typescript") {
            typescript.highlights = format!("{builtins}\n{}", typescript.highlights).into();
            registry.register("typescript", &typescript);
        }
        if let Some(mut javascript) = registry.language("javascript") {
            javascript.highlights = format!("{jsx}\n{builtins}\n{}", javascript.highlights).into();
            registry.register("javascript", &javascript);
        }
        if let (Some(mut tsx), Some(typescript)) =
            (registry.language("tsx"), registry.language("typescript"))
        {
            tsx.highlights = format!("{jsx}\n{}", typescript.highlights).into();
            tsx.injections = typescript.injections;
            tsx.injection_languages = typescript.injection_languages;
            registry.register("tsx", &tsx);
        }
        if let Some(mut astro) = registry.language("astro") {
            astro.injections = include_str!("../../../../assets/highlights/astro-injections.scm").into();
            astro.injection_languages.push("tsx".into());
            registry.register("astro", &astro);
        }
        if let Some(mut svelte) = registry.language("svelte") {
            svelte.injections = include_str!("../../../../assets/highlights/svelte-injections.scm").into();
            registry.register("svelte", &svelte);
        }
        if let Some(mut vue) = registry.language("html") {
            vue.name = "vue".into();
            vue.injections = include_str!("../../../../assets/highlights/vue-injections.scm").into();
            vue.injection_languages = ["javascript", "typescript", "tsx", "css"]
                .map(Into::into)
                .to_vec();
            registry.register("vue", &vue);
        }
        // The toolkit currently uses JavaScript injections for both EJS and ERB.
        if let Some(mut config) = registry.language("erb") {
            config.injections = r#"
                ((content) @injection.content (#set! injection.language "html") (#set! injection.combined))
                ((code) @injection.content (#set! injection.language "ruby") (#set! injection.combined))
            "#.to_owned().into();
            config.injection_languages = vec!["html".into(), "ruby".into()];
            registry.register("erb", &config);
        }
    });
}
