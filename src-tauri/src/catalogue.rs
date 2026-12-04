//! Decoder for the verified graphics catalogue revision.
use flate2::bufread::ZlibDecoder;
use flate2::{Decompress, FlushDecompress, Status};
use memmap2::Mmap;
use regex::bytes::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Hash = [u8; 32];
type Digest = [u8; 16];
type Matches = HashMap<(u8, Digest), Option<Hash>>;
const LIBRARY_START: usize = 0x10579000;
const SKIP: [usize; 5] = [8893, 10539, 10540, 10543, 12510];
const PIPELINES: &str = "known-pipelines.bin";
const SHADERS: &str = "known-shaders.bin";

fn bytes(input: &[u8], start: usize, length: usize) -> Result<&[u8]> {
    input
        .get(start..start.checked_add(length).ok_or("offset overflow")?)
        .ok_or_else(|| "truncated archive field".into())
}

fn word(input: &[u8], start: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(bytes(input, start, 4)?.try_into()?))
}

fn half(input: &[u8], start: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(bytes(input, start, 2)?.try_into()?))
}

fn require(condition: bool) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err("unsupported shader archive layout".into())
    }
}

struct Library {
    data: Vec<u8>,
    graphics: usize,
    table: usize,
    blobs: usize,
    blob_start: usize,
    blob_end: usize,
}

impl Library {
    fn read(archive: &[u8], tick: &mut impl FnMut(u64, u64) -> Result<()>) -> Result<Self> {
        let mut data = Vec::new();
        let mut position = LIBRARY_START;
        loop {
            tick(0, 0)?;
            let stream = archive
                .get(position..)
                .ok_or("archive ends before the pipeline library")?;
            let offset = stream
                .windows(2)
                .position(|pair| pair[0] == 0x78 && matches!(pair[1], 1 | 0x5e | 0x9c | 0xda))
                .ok_or("pipeline library stream missing")?;
            let stream = &stream[offset..];
            let mut decoder = ZlibDecoder::new(stream);
            let count = (&mut decoder).take(131073).read_to_end(&mut data)?;
            require(count > 0 && count <= 131072 && decoder.total_in() > 0)?;
            position += offset + decoder.total_in() as usize;

            require(data.len() >= 128 && data.starts_with(b"PS\0\x09"))?;
            let graphics = word(&data, 0x50)? as usize;
            let compute = word(&data, 0x54)? as usize;
            let blobs = word(&data, 0x58)? as usize;
            let programs = word(&data, 0x5c)? as usize;
            let table = 128 + graphics * 112 + compute * 24;
            let blob_start = table + (blobs + programs) * 8;
            let blob_end = blob_start + word(&data, 0x60)? as usize;
            require(graphics == 25471 && blob_end <= 512 * 1024 * 1024)?;
            if data.len() >= blob_end {
                return Ok(Self {
                    data,
                    graphics,
                    table,
                    blobs,
                    blob_start,
                    blob_end,
                });
            }
        }
    }

    fn blob(&self, index: u32) -> Result<&[u8]> {
        let index = index as usize;
        require(index < self.blobs)?;
        let start = word(&self.data, self.table + index * 8)? as usize;
        let length = word(&self.data, self.table + index * 8 + 4)? as usize;
        bytes(&self.data[self.blob_start..self.blob_end], start, length)
    }
}

fn shader_key(data: &[u8]) -> Result<Option<(u8, Digest)>> {
    let end = 32 + word(data, 28)? as usize * 4;
    let mut stage = None;
    let mut digest = None;
    for offset in bytes(data, 32, end - 32)?.chunks_exact(4) {
        let part = u32::from_le_bytes(offset.try_into()?) as usize;
        require(part >= end)?;
        let payload = bytes(data, part + 8, word(data, part + 4)? as usize)?;
        match bytes(data, part, 4)? {
            b"DXIL" => {
                stage = match half(payload, 2)? {
                    0 => Some(1),
                    1 => Some(0),
                    13 => Some(7),
                    _ => None,
                }
            }
            b"HASH" => digest = Some(bytes(payload, 4, 16)?.try_into()?),
            _ => {}
        }
    }
    Ok(stage.zip(digest))
}

fn stage_digest(data: &[u8]) -> Option<Digest> {
    let head = match data.first()? {
        2 => 16,
        3 => 24,
        _ => return None,
    };
    if *data.get(head - 4)? != 0x40 {
        return None;
    }
    let mut cursor = head;
    loop {
        match word(data, cursor).ok()? {
            0x41 | 0x42 => cursor += 32,
            0x43 => return bytes(data, cursor + 4, 16).ok()?.try_into().ok(),
            _ => return None,
        }
    }
}

fn scan(
    archive: &[u8],
    tick: &mut impl FnMut(u64, u64) -> Result<()>,
) -> Result<(Matches, BTreeMap<Hash, (u8, Vec<u8>)>)> {
    let source = archive
        .get(..LIBRARY_START)
        .ok_or("shader archive is too small")?;
    let entry = Regex::new(r"(?s-u)([!-~]{3,200})\x00.(....)(....)(....)(....)")?;
    let mut matches = Matches::new();
    let mut shaders = BTreeMap::new();
    let mut position = 0;
    // Scan in bounded windows so cancellation is checked even between entries.
    while position < source.len() {
        tick(position as u64, source.len() as u64)?;
        let limit = (position + (1 << 20)).min(source.len());
        let window = &source[position..limit];
        let Some(fields) = entry.captures(window) else {
            position = if limit == source.len() {
                limit
            } else {
                limit - 218
            };
            continue;
        };
        let name_end = position + fields.get(1).unwrap().end();
        let payload = position + fields.get(0).unwrap().end();
        position = name_end + 1;
        if fields[2] != fields[4] {
            continue;
        }
        let compressed = word(&fields[2], 0)? as usize;
        let size = word(&fields[5], 0)? as usize;
        if !(17..64 << 20).contains(&compressed) || !(33..256 << 20).contains(&size) {
            continue;
        }
        // Inspect the magic before allocating space for a full candidate.
        let encoded = match bytes(archive, payload, compressed) {
            Ok(data) => data,
            Err(_) => continue,
        };
        let mut decoder = Decompress::new(false);
        let mut prefix = [0; 4];
        if decoder
            .decompress(encoded, &mut prefix, FlushDecompress::None)
            .is_err()
            || decoder.total_out() != 4
            || &prefix != b"DXBC"
        {
            continue;
        }
        let mut decoder = Decompress::new(false);
        let mut decoded = vec![0; size + 1];
        if !matches!(
            decoder.decompress(encoded, &mut decoded, FlushDecompress::Finish),
            Ok(Status::StreamEnd)
        ) || decoder.total_out() as usize != size
        {
            continue;
        }
        decoded.truncate(size);
        position = payload + compressed;
        if let Some(key) = shader_key(&decoded)? {
            let hash = *blake3::hash(&decoded).as_bytes();
            matches
                .entry(key)
                .and_modify(|old| {
                    if *old != Some(hash) {
                        *old = None;
                    }
                })
                .or_insert(Some(hash));
            shaders.entry(hash).or_insert((key.0, decoded));
        }
    }
    Ok((matches, shaders))
}

fn push_word(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn format(value: u32) -> u32 {
    match value {
        118 => 45,
        119 => 46,
        120 => 47,
        _ => value,
    }
}

enum Recipe {
    Matched(Vec<u8>, Vec<Hash>),
    MissingShader,
    Metadata,
}

fn recipe(library: &Library, record: &[u8], matches: &Matches) -> Result<Recipe> {
    let state = library.blob(word(record, 8)?)?;
    let meta = library.blob(word(record, 12)?)?;
    let config = word(state, 4)?;
    let primary = half(state, 40)? as usize;
    require(
        matches!((config, primary), (4, 0x11c) | (6, 0x170))
            && primary + half(state, 42)? as usize + 28 == state.len()
            && word(state, 8)? == 0x100060
            && word(meta, 4)? == 0x1000,
    )?;
    if bytes(meta, 0x27, 6)? != [0, 1, 0, 0, 0, 0] {
        return Ok(Recipe::Metadata);
    }
    let targets = meta[0x25] & 15;
    let topology = meta[0x26] & 63;
    require(
        word(meta, 0x18)? == 0
            && targets <= 8
            && matches!(topology, 2 | 3 | 19)
            && (config != 6 || topology == 3)
            && word(meta, 0x3c)? == 12
            && bytes(meta, 0x40, 12)?.iter().all(|&v| v == 0),
    )?;

    let mut stages = Vec::new();
    for (slot, field) in record[56..112].chunks_exact(8).enumerate() {
        if word(field, 0)? == u32::MAX {
            continue;
        }
        let stage = match slot {
            0 => 1,
            1 => 0,
            2 => 7,
            _ => return Ok(Recipe::MissingShader),
        };
        let index = word(field, 4)?;
        if index == u32::MAX {
            return Ok(Recipe::MissingShader);
        }
        let hash = stage_digest(library.blob(index)?)
            .and_then(|digest| matches.get(&(stage, digest)).copied().flatten());
        let Some(hash) = hash else {
            return Ok(Recipe::MissingShader);
        };
        stages.push((stage, hash));
    }
    require(!stages.is_empty())?;
    stages.sort_by_key(|(stage, _)| *stage == 1);
    let mut out = vec![stages.len() as u8];
    for (stage, hash) in &stages {
        out.push(*stage);
        out.extend_from_slice(hash);
    }
    out.push(1);

    let context = if config == 6 { 0xac } else { 0x58 };
    let get = |offset| word(state, context + offset);
    let raster = get(0x48)?;
    let depth = get(0x60)?;
    let stencil = get(0x64)?;
    let bias = f32::from_bits(get(0x5c)?);
    require(
        raster & 3 < 3
            && get(0x4c)? == 8
            && bias.is_finite()
            && bias.fract() == 0.0
            && get(0x68)? == get(0x6c)?
            && get(0x70)? == 0,
    )?;
    out.push((depth >> 3 & 1) as u8);
    push_word(&mut out, get(0x54)?);
    push_word(&mut out, (f32::from_bits(get(0x58)?) / 16.0).to_bits());

    let mut values = vec![0, (meta[0x2c] & 1).into()];
    let blend_ops = [1, 2, 4, 5, 3];
    for target in 0..8 {
        let blend = get(0x78 + target * 4)?;
        require(blend >> 31 == 1)?;
        let enabled = blend >> 30 & 1;
        values.extend([enabled, 0]);
        if enabled == 0 {
            values.extend([2, 1, 1, 2, 1, 1]);
        } else {
            let op = |shift: u32| {
                blend_ops
                    .get(((blend >> shift) & 7_u32) as usize)
                    .copied()
                    .ok_or("unsupported blend operation")
            };
            values.extend([
                (blend & 31) + 1,
                (blend >> 8 & 31) + 1,
                op(5)?,
                (blend >> 16 & 31) + 1,
                (blend >> 24 & 31) + 1,
                op(21)?,
            ]);
        }
        values.extend([
            u32::from(meta[0x2d + target]),
            get(0x74)? >> (4 * target) & 15,
        ]);
    }
    values.extend([
        word(meta, 0x1c)?,
        (raster >> 8 & 7) + 1,
        (raster & 3) + 1,
        u32::from(raster & 4 == 0),
        (bias as i64) as u32,
        u32::from(get(0x44)? & (1 << 26) == 0),
        0,
        0,
        0,
        0,
    ]);
    values.extend([
        depth >> 1 & 1,
        depth >> 2 & 1,
        (depth >> 4 & 7) + 1,
        depth & 1,
        u32::from(*bytes(state, context + 0x69, 1)?.first().unwrap()),
        u32::from(*bytes(state, context + 0x6a, 1)?.first().unwrap()),
    ]);
    let stencil_ops = [0, 1, 3, 5, 6, 7, 8, 9, 2, 4, 10, 11, 12, 13, 14, 15];
    for (shifts, compare) in [([0, 8, 4], 8), ([12, 20, 16], 20)] {
        for shift in shifts {
            let index = stencil_ops
                .iter()
                .position(|&v| v == (stencil >> shift & 15))
                .unwrap();
            require(index < 8)?;
            values.push(index as u32 + 1);
        }
        values.push((depth >> compare & 7) + 1);
    }
    values.extend([u32::from(meta[0x27] & 3), topology.into(), targets.into()]);
    values.extend(meta[16..24].iter().map(|&v| match v {
        86 | 115 => 28,
        67 => 10,
        _ => format(v.into()),
    }));
    values.extend([format(meta[0x24].into()), 1, 0]);
    require(values.len() == 120)?;
    for value in values {
        push_word(&mut out, value);
    }

    let elements = word(meta, 0x4c)?;
    out.push(u8::try_from(elements)?);
    let mut cursor = 0x50;
    for _ in 0..elements {
        let size = word(meta, cursor)? as usize;
        cursor += 4;
        let name = bytes(meta, cursor, size)?
            .strip_suffix(&[0])
            .ok_or("unterminated semantic name")?;
        require(!name.contains(&0))?;
        out.push(u8::try_from(name.len())?);
        out.extend_from_slice(name);
        cursor += size;
        for field in 0..6 {
            let value = word(meta, cursor + field * 4)?;
            push_word(&mut out, if field == 1 { format(value) } else { value });
        }
        cursor += 24;
    }
    require(meta[cursor..].iter().all(|&v| v == 0))?;
    Ok(Recipe::Matched(
        out,
        stages.into_iter().map(|(_, hash)| hash).collect(),
    ))
}

pub fn ensure(
    archive: &Path,
    output: &Path,
    mut tick: impl FnMut(u64, u64) -> std::result::Result<(), String>,
) -> std::result::Result<(), String> {
    generate(archive, output, &mut |done, total| Ok(tick(done, total)?))
        .map_err(|error| format!("Could not prepare the pipeline catalogue: {error}. Check the selected game folder and cache."))
}

// The runner can append compatible records. Check framing without requiring the
// original hashes on every Play, and leave interpretation to the runner.
fn complete_book(path: &Path, shader_book: bool) -> Result<bool> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let mut cursor = 0;
    let mut header = [0; 37];
    let prefix = if shader_book { 37 } else { 4 };
    while cursor < length {
        if length - cursor < prefix as u64 {
            return Ok(false);
        }
        file.read_exact(&mut header[..prefix])?;
        let size = word(&header, if shader_book { 33 } else { 0 })? as u64;
        let minimum = if shader_book { 32 } else { 17 };
        if size < minimum || size > length - cursor - prefix as u64 {
            return Ok(false);
        }
        file.seek(SeekFrom::Current(size as i64))?;
        cursor += prefix as u64 + size;
    }
    Ok(length > 0)
}

fn generate(
    archive: &Path,
    output: &Path,
    tick: &mut impl FnMut(u64, u64) -> Result<()>,
) -> Result<()> {
    tick(0, 0)?;
    if output.join(PIPELINES).is_file() && output.join(SHADERS).is_file() {
        if complete_book(&output.join(PIPELINES), false)?
            && complete_book(&output.join(SHADERS), true)?
        {
            return Ok(());
        }
        return Err(
            "the catalogue is incomplete; clear the project's shader cache and retry".into(),
        );
    }
    if output.exists() && output.read_dir()?.next().is_some() {
        return Err(
            "the pipeline cache has unexpected files; clear the project's shader cache and retry"
                .into(),
        );
    }
    let file = File::open(archive)?;
    // The selected archive is a read-only input and must remain unchanged during generation.
    let archive = unsafe { Mmap::map(&file)? };
    let library = Library::read(&archive, tick)?;
    let (matches, shaders) = scan(&archive, tick)?;
    let mut recipes = Vec::new();
    let mut used = BTreeSet::new();
    let mut missing = 0;
    let mut metadata = 0;
    for index in 0..library.graphics {
        tick(index as u64, library.graphics as u64)?;
        if SKIP.contains(&index) {
            continue;
        }
        let record = bytes(&library.data, 128 + index * 112, 112)?;
        match recipe(&library, record, &matches)? {
            Recipe::Matched(payload, hashes) => {
                recipes.push(payload);
                used.extend(hashes);
            }
            Recipe::MissingShader => missing += 1,
            Recipe::Metadata => metadata += 1,
        }
    }
    require((recipes.len(), used.len(), missing, metadata) == (23957, 14927, 1488, 21))?;
    let parent = output.parent().ok_or("cache folder has no parent")?;
    fs::create_dir_all(parent)?;
    let temporary = tempfile::tempdir_in(parent)?;
    let mut pipelines = BufWriter::new(File::create(temporary.path().join(PIPELINES))?);
    let mut library = BufWriter::new(File::create(temporary.path().join(SHADERS))?);
    for payload in recipes {
        tick(0, 0)?;
        pipelines.write_all(&((payload.len() + 16) as u32).to_le_bytes())?;
        pipelines.write_all(&blake3::hash(&payload).as_bytes()[..16])?;
        pipelines.write_all(&payload)?;
    }
    for hash in used {
        tick(0, 0)?;
        let (stage, data) = &shaders[&hash];
        library.write_all(&[*stage])?;
        library.write_all(&hash)?;
        library.write_all(&(data.len() as u32).to_le_bytes())?;
        library.write_all(data)?;
    }
    for (mut writer, name, expected) in [
        (
            pipelines,
            PIPELINES,
            "8ebe7171b8935aa9f1c71ce92758e664b1b80593b0d5c71adf7e5e780139364e",
        ),
        (
            library,
            SHADERS,
            "32e84b111fdda90dfe2831320e61bb02c265621d6da3b51a6e6e80cb555f641d",
        ),
    ] {
        writer.flush()?;
        writer.get_ref().sync_all()?;
        drop(writer);
        let mut file = File::open(temporary.path().join(name))?;
        let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
        let mut buffer = [0; 65536];
        loop {
            tick(0, 0)?;
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
        }
        let actual: String = digest
            .finish()
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if actual != expected {
            return Err(format!("{name} does not match the verified archive batch").into());
        }
    }
    tick(0, 0)?;
    if output.exists() {
        fs::remove_dir(output)?;
    }
    fs::rename(temporary.path(), output)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_shader_stage_and_digest_from_dxbc_parts() {
        let mut container = vec![0; 32];
        container[..4].copy_from_slice(b"DXBC");
        container[28..32].copy_from_slice(&2_u32.to_le_bytes());
        push_word(&mut container, 40);
        push_word(&mut container, 52);
        container.extend_from_slice(b"DXIL");
        push_word(&mut container, 4);
        container.extend_from_slice(&[0x60, 0, 13, 0]);
        container.extend_from_slice(b"HASH");
        push_word(&mut container, 20);
        push_word(&mut container, 0);
        container.extend_from_slice(&[42; 16]);
        assert_eq!(shader_key(&container).unwrap(), Some((7, [42; 16])));
        container.pop();
        assert!(shader_key(&container).is_err());
    }

    #[test]
    fn serializes_a_graphics_record_in_runner_order() {
        let mut state = vec![0; 0x11c + 28];
        state[4..8].copy_from_slice(&4_u32.to_le_bytes());
        state[8..12].copy_from_slice(&0x100060_u32.to_le_bytes());
        state[40..42].copy_from_slice(&0x11c_u16.to_le_bytes());
        state[0x58 + 0x4c] = 8;
        for index in 0..8 {
            state[0x58 + 0x78 + 4 * index + 3] = 128;
        }
        let mut meta = vec![0; 0x50];
        meta[4..8].copy_from_slice(&0x1000_u32.to_le_bytes());
        meta[0x26] = 3;
        meta[0x28] = 1;
        meta[0x3c] = 12;
        let mut stage = vec![0; 16];
        stage[0] = 2;
        stage[12] = 0x40;
        push_word(&mut stage, 0x43);
        stage.extend_from_slice(&[8; 16]);
        let mut data = Vec::new();
        for (offset, size) in [
            (0, state.len()),
            (state.len(), meta.len()),
            (state.len() + meta.len(), stage.len()),
        ] {
            push_word(&mut data, offset as u32);
            push_word(&mut data, size as u32);
        }
        let blob_start = data.len();
        data.extend(state);
        data.extend(meta);
        data.extend(stage);
        let library = Library {
            blob_end: data.len(),
            data,
            graphics: 1,
            table: 0,
            blobs: 3,
            blob_start,
        };
        let mut record = vec![0; 112];
        record[12] = 1;
        record[56..].fill(255);
        record[56..64].copy_from_slice(&[0, 0, 0, 0, 2, 0, 0, 0]);
        record[64..72].copy_from_slice(&[0, 0, 0, 0, 2, 0, 0, 0]);
        let matches = HashMap::from([((1, [8; 16]), Some([1; 32])), ((0, [8; 16]), Some([2; 32]))]);
        let Recipe::Matched(payload, hashes) = recipe(&library, &record, &matches).unwrap() else {
            panic!("expected a matched recipe");
        };
        assert_eq!(hashes, [[2; 32], [1; 32]]);
        assert_eq!(payload.len(), 1 + 2 * 33 + 1 + 9 + 120 * 4 + 1);
        assert_eq!(
            (payload[0], payload[1], payload[34], payload[67]),
            (2, 0, 1, 1)
        );
    }

    #[test]
    fn cancellation_and_invalid_input_leave_existing_files_alone() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("cache/pipelines");
        let archive = temp.path().join("shaders.rpf");
        fs::write(&archive, b"synthetic archive").unwrap();
        assert!(
            ensure(&archive, &output, |_, _| Err("cancelled fixture".into()))
                .unwrap_err()
                .contains("cancelled fixture")
        );
        assert!(!output.exists());
        assert!(ensure(&archive, &output, |_, _| Ok(())).is_err());
        assert!(!output.exists());
        fs::create_dir_all(&output).unwrap();
        fs::write(output.join(PIPELINES), b"keep me").unwrap();
        assert!(ensure(&archive, &output, |_, _| Ok(())).is_err());
        assert_eq!(fs::read(output.join(PIPELINES)).unwrap(), b"keep me");
    }
}
