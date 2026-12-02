# Repository scripts

[Architecture](../docs/architecture.md) · [构建与发布](../docs/releasing.zh-CN.md)

Run the commands from the repository root unless a directory is specified.

| Task | Entry point |
| --- | --- |
| Build the macOS app or installer | [bundle-macos.sh](bundle-macos.sh), [package-dmg.sh](package-dmg.sh), [fetch-sparkle.sh](fetch-sparkle.sh). The [macos/](macos) helpers build the Finder extension, check dependencies, sign bundles and generate release feeds. See [build and release](../docs/releasing.md). |
| Update shared reader inputs | [generate-format-catalog.py](generate-format-catalog.py) `--write` updates generated format routing and documentation. [generate-reader-limits.py](generate-reader-limits.py) `--docs` updates the published limit inventories. Cargo generates the language-specific limits and [action presets](generate-reader-actions.py). |
| Update visual assets | [generate-file-icons.mjs](generate-file-icons.mjs) imports file-type icons. [render-icons.mjs](render-icons.mjs) renders Glim brand variants from the canonical SVG. [markdown/](markdown) rebuilds the [offline diagram assets](../assets/markdown/README.md) using its pinned npm dependencies. |
| Check module boundaries and resources | [check-architecture.py](check-architecture.py), [check-locales.py](check-locales.py), [check-icons.py](check-icons.py). |
| Verify native preview or updates | [test-native-preview.sh](test-native-preview.sh) `--contracts-only` checks Swift decoding and preview resource contracts. [test-updater.sh](test-updater.sh) and [test-updater-install.py](test-updater-install.py) cover the updater in isolation. |
| Measure interaction or summarize exported metrics | [measure-source-reader.py](measure-source-reader.py) runs the [source reader measurement](../docs/reader-resources.md#source-interaction-measurement). [telemetry/](telemetry) processes local exports following the [telemetry reference](../docs/telemetry.md). [update-download-history.py](update-download-history.py) refreshes the [public download history](../docs/download-stats/README.md) in CI. |

[glim](glim) is the launcher installed inside the app bundle. The [Glim skill](../skills/glim/SKILL.md) documents the terminal commands it exposes.
