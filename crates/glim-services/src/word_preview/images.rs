//! Preserve inline DOCX images that textutil drops, using temporary text anchors.
use super::*;
use std::{collections::HashMap, fmt::Write as _};

pub(super) fn prepare(
    path: &Path,
    directory: &Path,
    cancel: &Cancellation,
) -> Result<(PathBuf, Vec<(String, String)>)> {
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("docx"))
    {
        return Ok((path.to_owned(), Vec::new()));
    }
    let mut archive = zip::ZipArchive::new(crate::work::Reader {
        inner: File::open(path)?,
        cancel: cancel.clone(),
    })?;
    let content = scans::xml(&mut archive, "word/document.xml", cancel)?;
    let document = roxmltree::Document::parse(&content)?;
    let relationships = scans::xml(&mut archive, "word/_rels/document.xml.rels", cancel)?;
    let relationships = roxmltree::Document::parse(&relationships)?;
    const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const DRAWING: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
    const VML: &str = "urn:schemas-microsoft-com:vml";
    let is_drawing = |node: &roxmltree::Node<'_, '_>| {
        node.has_tag_name((WORD, "drawing")) || node.has_tag_name((WORD, "pict"))
    };
    let mut image_ids = HashMap::new();
    for node in document.descendants() {
        cancel.check()?;
        let id = if node.has_tag_name((DRAWING, "blip")) {
            node.attribute((REL, "embed"))
        } else if node.has_tag_name((VML, "imagedata")) {
            node.attribute((REL, "id"))
        } else {
            None
        };
        // Text boxes can contain their own drawings. A nested image belongs
        // to its closest drawing so it does not replace the text box itself.
        if let Some(id) = id
            && let Some(owner) = node.ancestors().find(&is_drawing)
        {
            image_ids.entry(owner.id()).or_insert(id);
        }
    }
    let mut patched = String::new();
    let mut cursor = 0;
    let mut images = Vec::new();
    let nonce: String = directory
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    for node in document.descendants().filter(is_drawing) {
        cancel.check()?;
        let Some(&id) = image_ids.get(&node.id()) else {
            continue;
        };
        let range = node.range();
        if range.start < cursor {
            // An enclosing drawing with its own image already covered this node.
            continue;
        }
        let relation = relationships
            .descendants()
            .find(|n| n.attribute("Id") == Some(id))
            .context("Missing Word image relationship")?;
        if relation.attribute("TargetMode") == Some("External") {
            continue;
        }
        let target = relation
            .attribute("Target")
            .context("Missing Word image target")?;
        ensure!(
            target.starts_with("media/")
                && !target.contains('\\')
                && !target.split('/').any(|p| p == ".."),
            "Unsupported Word image target"
        );
        let index = images.len();
        let original = directory.join(format!("inline-source-{index}"));
        cancel.copy(
            archive.by_name(&format!("word/{target}"))?,
            File::create(&original)?,
        )?;
        let png = crate::inline_images::thumbnail_png_cancellable(
            &original,
            limits::INLINE_IMAGE_PREVIEW_EDGE,
            cancel,
        )?;
        std::fs::remove_file(original)?;
        let filename = format!("inline-{index}.png");
        std::fs::write(directory.join(&filename), png)?;
        let marker = format!("GLIMIMAGE{nonce}N{index}END");
        patched.push_str(
            content
                .get(cursor..range.start)
                .context("Invalid Word image position")?,
        );
        write!(patched, "<w:t xmlns:w=\"{WORD}\">{marker}</w:t>")?;
        cursor = range.end;
        images.push((marker, format!("<img src=\"{filename}\" loading=\"lazy\" alt=\"\" style=\"max-width:100%;height:auto;background:white\">")));
    }
    if images.is_empty() {
        return Ok((path.to_owned(), images));
    }
    patched.push_str(
        content
            .get(cursor..)
            .context("Invalid Word image position")?,
    );
    let prepared = directory.join("images.docx");
    let mut output = zip::ZipWriter::new(File::create(&prepared)?);
    for index in 0..archive.len() {
        cancel.check()?;
        let entry = archive.by_index_raw(index)?;
        if entry.name()? == "word/document.xml" {
            output.start_file(
                "word/document.xml",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )?;
            cancel.copy(patched.as_bytes(), &mut output)?;
        } else {
            output.raw_copy_file(entry)?;
        }
    }
    output.finish()?;
    Ok((prepared, images))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn inline_picture_in_text_box_preserves_the_enclosing_xml() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("text-box.docx");
        let mut archive = zip::ZipWriter::new(File::create(&source)?);
        let options = zip::write::SimpleFileOptions::default();
        archive.start_file("word/document.xml", options)?;
        archive.write_all(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                 xmlns:v="urn:schemas-microsoft-com:vml"
                 xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
              <w:body><w:p><w:r><w:pict><v:shape><v:textbox><w:txbxContent>
                <w:p><w:r><w:t>图注</w:t><w:pict><v:shape><v:imagedata r:id="rId1"/></v:shape></w:pict></w:r></w:p>
              </w:txbxContent></v:textbox></v:shape></w:pict></w:r></w:p></w:body>
            </w:document>"#
                .as_bytes(),
        )?;
        archive.start_file("word/_rels/document.xml.rels", options)?;
        archive.write_all(
            br#"<Relationships><Relationship Id="rId1" Target="media/picture.png"/></Relationships>"#,
        )?;
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut png, image::ImageFormat::Png)?;
        archive.start_file("word/media/picture.png", options)?;
        archive.write_all(png.get_ref())?;
        archive.finish()?;

        let cancel = Cancellation::default();
        let (prepared, images) = prepare(&source, directory.path(), &cancel)?;
        assert_eq!(images.len(), 1);
        let mut prepared = zip::ZipArchive::new(File::open(prepared)?)?;
        let xml = scans::xml(&mut prepared, "word/document.xml", &cancel)?;
        let document = roxmltree::Document::parse(&xml)?;
        let text_box = document
            .descendants()
            .find(|node| node.has_tag_name(("urn:schemas-microsoft-com:vml", "textbox")))
            .context("The enclosing text box must remain")?;
        let text: Vec<_> = text_box
            .descendants()
            .filter(|node| node.is_text())
            .filter_map(|node| node.text())
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .collect();
        assert_eq!(text, ["图注", images[0].0.as_str()]);
        assert!(directory.path().join("inline-0.png").is_file());
        Ok(())
    }
}
