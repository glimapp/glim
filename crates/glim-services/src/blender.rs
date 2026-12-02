//! Read the scene and object inventory without evaluating Blender data.
use crate::{limits, resources, work::Cancellation};
use anyhow::{Context, Result, bail, ensure};
use blend::parsers::{
    Endianness, PointerSize,
    blend::{FileFormat, Header},
    dna::{Dna, DnaParseContext},
};
use image::ImageEncoder;
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
};

pub struct Project {
    pub path: PathBuf,
    pub fingerprint: String,
    pub version: String,
    pub scenes: Vec<String>,
    pub objects: Vec<String>,
    pub thumbnail: Option<Thumbnail>,
}

pub struct Thumbnail {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub fn supports(path: &Path) -> bool {
    glim_core::formats::FormatSet::Blender.matches(path)
}

pub fn read(path: &Path, cancel: &Cancellation) -> Result<Project> {
    let file = File::open(path)?;
    let stamp = file.metadata()?;
    let mut input = BufReader::new(uncompressed(file, cancel)?);
    let mut bytes = [0; 17];
    input.read_exact(&mut bytes[..12])?;
    ensure!(&bytes[..7] == b"BLENDER", "Invalid Blender file header");
    let header_len = match bytes[7] {
        b'-' | b'_' => {
            ensure!(
                bytes[9..12].iter().all(u8::is_ascii_digit),
                "Invalid Blender version"
            );
            12
        }
        _ => {
            input.read_exact(&mut bytes[12..])?;
            ensure!(
                &bytes[7..13] == b"17-01v" && bytes[13..].iter().all(u8::is_ascii_digit),
                "Unsupported Blender file header"
            );
            17
        }
    };
    let (_, header) = blend::parsers::blend::header(&bytes[..header_len])
        .map_err(|_| anyhow::anyhow!("Invalid Blender file header"))?;
    let length = input.seek(SeekFrom::End(0))?;
    input.seek(SeekFrom::Start(header_len as u64))?;

    let mut project = Project {
        path: path.to_path_buf(),
        fingerprint: format!("blend:{}:{:?}", stamp.len(), stamp.modified().ok()),
        version: header.version.to_string(),
        scenes: Vec::new(),
        objects: Vec::new(),
        thumbnail: None,
    };
    let mut name = None;
    while let Some(block) = next_block(&mut input, &header, length, cancel)? {
        if &block.code == b"DNA1" {
            name = Some(id_name_range(&mut input, &header, block.size, cancel)?);
            break;
        }
        input.seek(SeekFrom::Start(block.end))?;
    }
    let name = name.context("Blender structure definitions are missing")?;
    input.seek(SeekFrom::Start(header_len as u64))?;
    let mut inventory_memory = resources::pool().reserve_working(0, 0)?;
    let mut names_bytes = 0_u64;
    while let Some(block) = next_block(&mut input, &header, length, cancel)? {
        match &block.code {
            b"SC\0\0" | b"OB\0\0" => {
                let rows = if block.code[0] == b'S' {
                    &mut project.scenes
                } else {
                    &mut project.objects
                };
                names_bytes += (name.len() + 2 * std::mem::size_of::<String>()) as u64;
                inventory_memory.try_grow_to(names_bytes)?;
                rows.push(read_name(&mut input, &name, &block)?);
            }
            b"TEST" if project.thumbnail.is_none() => {
                project.thumbnail = read_thumbnail(&mut input, &header, &block, cancel)?;
            }
            _ => {}
        }
        input.seek(SeekFrom::Start(block.end))?;
    }
    Ok(project)
}

fn uncompressed(file: File, cancel: &Cancellation) -> Result<File> {
    use ruzstd::decoding::{
        FrameDecoder, StreamingDecoder,
        errors::{FrameDecoderError, ReadFrameHeaderError},
    };
    let file_len = file.metadata()?.len();
    let mut source = BufReader::new(file);
    let magic = source.fill_buf()?;
    let gzip = magic.starts_with(&[0x1f, 0x8b]);
    let zstd = magic.starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
        || matches!(magic, [0x50..=0x5f, 0x2a, 0x4d, 0x18, ..]);
    if !gzip && !zstd {
        source.rewind()?;
        return Ok(source.into_inner());
    }

    let mut output = tempfile::tempfile()?;
    if gzip {
        cancel.copy(flate2::bufread::MultiGzDecoder::new(source), &mut output)?;
    } else {
        let mut decoder = FrameDecoder::new();
        // Blender writes concatenated frames and an optional skippable seek table.
        while !source.fill_buf()?.is_empty() {
            cancel.check()?;
            match StreamingDecoder::new_with_decoder(&mut source, &mut decoder) {
                Ok(frame) => {
                    cancel.copy(frame, &mut output)?;
                }
                Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                    length,
                    ..
                })) => {
                    let end = source.stream_position()?.checked_add(u64::from(length));
                    ensure!(
                        end.is_some_and(|end| end <= file_len),
                        "Truncated Zstandard seek table"
                    );
                    source.seek_relative(i64::from(length))?;
                }
                Err(error) => bail!("Invalid Blender Zstandard stream: {error}"),
            }
        }
    }
    output.rewind()?;
    Ok(output)
}

struct Block {
    code: [u8; 4],
    size: u64,
    end: u64,
}

fn next_block(
    input: &mut BufReader<File>,
    header: &Header,
    length: u64,
    cancel: &Cancellation,
) -> Result<Option<Block>> {
    cancel.check()?;
    let mut code = [0; 4];
    input.read_exact(&mut code)?;
    if &code == b"ENDB" {
        return Ok(None);
    }

    let mut rest = [0; 28];
    let size = match header.format {
        FileFormat::Legacy => {
            input.read_exact(&mut rest[..8 + header.pointer_size.bytes_num() + 4])?;
            u64::from(decode_u32(header, rest[..4].try_into()?))
        }
        FileFormat::New => {
            input.read_exact(&mut rest)?;
            u64::from_le_bytes(rest[12..20].try_into()?)
        }
    };
    let end = input
        .stream_position()?
        .checked_add(size)
        .context("Invalid Blender block size")?;
    ensure!(end <= length, "Truncated Blender block");
    Ok(Some(Block { code, size, end }))
}

fn decode_u32(header: &Header, bytes: [u8; 4]) -> u32 {
    match header.endianness {
        Endianness::Little => u32::from_le_bytes(bytes),
        Endianness::Big => u32::from_be_bytes(bytes),
    }
}

fn id_name_range(
    input: &mut BufReader<File>,
    header: &Header,
    size: u64,
    cancel: &Cancellation,
) -> Result<Range<usize>> {
    let (bytes, _input_memory) = resources::read_reserved(input.take(size), cancel)?;
    let _schema_memory = resources::reserve_parser(bytes.len())?;
    let (_, dna) = DnaParseContext::new(header.endianness, header.pointer_size)
        .dna(&bytes)
        .map_err(|_| anyhow::anyhow!("Invalid Blender structure definitions"))?;
    name_field(&dna, header.pointer_size).context("Blender ID name field is missing")
}

fn name_field(dna: &Dna, pointer: PointerSize) -> Option<Range<usize>> {
    let id = dna.structs.iter().find(|item| {
        dna.types
            .get(item.type_index)
            .is_some_and(|ty| ty.name == "ID")
    })?;
    // Scene and Object embed ID as their first field in the on-disk SDNA.
    let mut offset = 0_usize;
    for field in &id.fields {
        let name = dna.names.get(field.name_index)?;
        if let Some(width) = name
            .strip_prefix("name[")
            .and_then(|name| name.strip_suffix(']'))
        {
            let width: usize = width.parse().ok()?;
            let end = offset.checked_add(width)?;
            let id_size = dna.types.get(id.type_index)?.bytes_len;
            return (width >= 2 && end <= id_size).then_some(offset..end);
        }
        if !name.starts_with('*') {
            return None;
        }
        offset += pointer.bytes_num();
    }
    None
}

fn read_name(input: &mut BufReader<File>, name: &Range<usize>, block: &Block) -> Result<String> {
    ensure!(name.end as u64 <= block.size, "Truncated Blender ID");
    input.seek_relative(name.start as i64)?;
    let mut bytes = vec![0; name.len()];
    input.read_exact(&mut bytes)?;
    ensure!(bytes[..2] == block.code[..2], "Invalid Blender ID");
    let name = bytes[2..]
        .split(|byte| *byte == 0)
        .next()
        .unwrap_or_default();
    Ok(String::from_utf8_lossy(name).into_owned())
}

fn read_thumbnail(
    input: &mut BufReader<File>,
    header: &Header,
    block: &Block,
    cancel: &Cancellation,
) -> Result<Option<Thumbnail>> {
    if block.size < 8 {
        return Ok(None);
    }
    let mut dimensions = [0; 8];
    input.read_exact(&mut dimensions)?;
    let width = decode_u32(header, dimensions[..4].try_into()?);
    let height = decode_u32(header, dimensions[4..].try_into()?);
    let pixels = u64::from(width) * u64::from(height);
    if width == 0 || height == 0 || pixels > (block.size - 8) / 4 {
        return Ok(None);
    }
    let edge = u64::from(limits::IMAGE_PREVIEW_EDGE);
    let scale = u64::from(width.max(height)).max(edge);
    let out_width = (u64::from(width) * edge / scale).max(1) as u32;
    let out_height = (u64::from(height) * edge / scale).max(1) as u32;
    let bytes = u64::from(out_width) * u64::from(out_height) * 4;
    let _memory = resources::pool().reserve_working(bytes * 3, bytes * 3)?;
    let start = input.stream_position()?;
    let mut rgba = vec![0; bytes as usize];
    let stride = out_width as usize * 4;
    for (y, row) in rgba.chunks_exact_mut(stride).rev().enumerate() {
        cancel.check()?;
        let source_y = y as u64 * u64::from(height) / u64::from(out_height);
        let row_start = start + source_y * u64::from(width) * 4;
        input.seek(SeekFrom::Start(row_start))?;
        if width == out_width {
            input.read_exact(row)?;
        } else {
            let mut previous = 0;
            for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                let source_x = x as u64 * u64::from(width) / u64::from(out_width);
                input.seek_relative(((source_x - previous) * 4) as i64)?;
                input.read_exact(pixel)?;
                previous = source_x + 1;
            }
        }
    }
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png).write_image(
        &rgba,
        out_width,
        out_height,
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(Some(Thumbnail {
        png,
        width: out_width,
        height: out_height,
    }))
}
