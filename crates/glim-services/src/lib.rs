//! Blocking I/O services. Call from a background executor once the UI is running.

pub mod archive;
pub mod binary;
pub mod blender;
pub mod columnar;
pub mod content_search;
pub mod csv;
pub mod diagnostics;
pub mod documents;
pub mod drafts;
pub mod executables;
pub mod files;
pub mod formats;
mod fragmented_mp4;
pub mod geo;
pub mod git;
pub mod graph;
mod html;
pub mod inline_images;
pub mod integrations;
pub mod json;
pub mod limits;
pub mod locale;
pub mod markdown_export;
pub mod markdown_preview;
pub mod markup_images;
mod matroska;
pub mod media;
pub mod paged;
pub mod preferences;
pub mod preview;
mod qoi;
pub mod remote;
mod report;
pub mod resources;
pub mod safetensors;
pub mod spreadsheet;
pub mod sqlite;
mod storage;
pub mod streamed;
mod svg_preview;
pub mod telemetry;
pub mod text_formats;
pub mod vector_formats;
pub mod watch;
pub mod word_preview;
pub mod work;
pub mod workspace;
pub mod xmind;
mod xml;

pub mod updates;

pub mod books;

pub mod drawio;

pub mod openapi;
pub mod opml;

pub mod plist;

/// Open application state and import any legacy cache before workspace startup.
pub fn initialize() -> anyhow::Result<()> {
    storage::initialize()?;
    if let Err(error) = markdown_preview::migrate_legacy_cache() {
        log::warn!("Cannot migrate legacy diagram cache; source files preserved: {error:#}");
    }
    Ok(())
}
