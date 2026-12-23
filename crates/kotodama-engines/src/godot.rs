use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::cmp::Reverse;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use aes::Aes256;
use anyhow::{bail, Result};
use md5::{Digest, Md5};
use regex::Regex;
use walkdir::WalkDir;

use crate::types::{backup_copy_if_missing, is_meaningful_text, ExtractedEntry, InjectionOutcome};

const GODOT_PCK_MAGIC: &[u8; 4] = b"GDPC";

#[derive(Debug, Clone)]
pub struct PckEntry {
    pub path: String,
    pub offset: u64,
    pub size: u64,
    pub md5: [u8; 16],
}

#[derive(Debug, Clone)]
pub struct PckArchive {
    pub format_version: u32,
    pub engine_major: u32,
    pub engine_minor: u32,
    pub engine_patch: u32,
    pub files_base: u64,
    pub entries: Vec<PckEntry>,
}

impl PckArchive {
    pub fn read_header(path: &Path) -> Result<Self> {
        let mut f = File::open(path)?;
        let mut hdr = [0u8; 20];
        f.read_exact(&mut hdr)?;
        if &hdr[..4] != GODOT_PCK_MAGIC {
            bail!("Файл не является архивом Godot PCK (нет сигнатуры GDPC)");
        }
        let format_version = u32::from_le_bytes(hdr[4..8].try_into()?);
        let engine_major = u32::from_le_bytes(hdr[8..12].try_into()?);
        let engine_minor = u32::from_le_bytes(hdr[12..16].try_into()?);
        let engine_patch = u32::from_le_bytes(hdr[16..20].try_into()?);
        if format_version == 0 || format_version > 3 {
            bail!("Неподдерживаемая версия формата Godot PCK: {format_version}");
        }

        let mut files_base = 0u64;
        let mut flags = 0u32;
        if format_version >= 2 {
            let mut v2 = [0u8; 12];
            f.read_exact(&mut v2)?;
            flags = u32::from_le_bytes(v2[0..4].try_into()?);
            files_base = u64::from_le_bytes(v2[4..12].try_into()?);
        }

        let entries = if format_version >= 3 {
            // Godot 4.6+ (format v3): the directory lives at a separate offset,
            // and may have its own encrypted FileAccessEncrypted container.
            let mut dobuf = [0u8; 8];
            f.read_exact(&mut dobuf)?;
            let dir_offset = u64::from_le_bytes(dobuf);
            f.seek(SeekFrom::Start(dir_offset))?;
            let count = read_u32_le(&mut f)? as usize;
            if flags & 1 != 0 {
                let plain = decrypt_pck_directory(&mut f, path, flags)?;
                read_pck_entries(&mut Cursor::new(plain), count, format_version, files_base)?
            } else {
                read_pck_entries(&mut f, count, format_version, files_base)?
            }
        } else {
            let mut reserved = [0u8; 64];
            f.read_exact(&mut reserved)?;
            let count = read_u32_le(&mut f)? as usize;
            if flags & 1 != 0 {
                let plain = decrypt_pck_directory(&mut f, path, flags)?;
                read_pck_entries(&mut Cursor::new(plain), count, format_version, files_base)?
            } else {
                read_pck_entries(&mut f, count, format_version, files_base)?
            }
        };

        Ok(Self {
            format_version,
            engine_major,
            engine_minor,
            engine_patch,
            files_base,
            entries,
        })
    }

    pub fn read_file_bytes(&self, pck_path: &Path, entry: &PckEntry) -> Result<Vec<u8>> {
        let mut f = File::open(pck_path)?;
        f.seek(SeekFrom::Start(entry.offset))?;
        let mut buf = vec![0u8; entry.size as usize];
        f.read_exact(&mut buf)?;
        Ok(buf)
    }

    /// Build a valid standalone Godot `z_kotodama.pck` patch archive.
    pub fn write_patch_pck(out_path: &Path, files: &[(String, Vec<u8>)]) -> Result<()> {
        let mut f = File::create(out_path)?;
        f.write_all(GODOT_PCK_MAGIC)?;
        f.write_all(&1u32.to_le_bytes())?; // format v1 (universally loaded by Godot 3 & 4)
        f.write_all(&4u32.to_le_bytes())?;
        f.write_all(&2u32.to_le_bytes())?;
        f.write_all(&0u32.to_le_bytes())?;
        f.write_all(&[0u8; 64])?; // reserved 16 * u32

        f.write_all(&(files.len() as u32).to_le_bytes())?;

        // Pad paths to 4-byte boundary as required by Godot PCK
        let mut index_records = Vec::with_capacity(files.len());
        let mut placeholder_offsets = Vec::with_capacity(files.len());
        for (res_path, data) in files {
            let mut path_bytes = res_path.as_bytes().to_vec();
            while path_bytes.len() % 4 != 0 || path_bytes.is_empty() {
                path_bytes.push(0);
            }
            let hash: [u8; 16] = Md5::digest(data).into();
            f.write_all(&(path_bytes.len() as u32).to_le_bytes())?;
            f.write_all(&path_bytes)?;
            let off_pos = f.stream_position()?;
            f.write_all(&0u64.to_le_bytes())?;
            f.write_all(&(data.len() as u64).to_le_bytes())?;
            f.write_all(&hash)?;
            placeholder_offsets.push(off_pos);
            index_records.push(data);
        }

        let mut data_offsets = Vec::with_capacity(files.len());
        for data in index_records {
            let cur = f.stream_position()?;
            let pad = (16 - (cur % 16)) % 16;
            if pad > 0 {
                f.write_all(&vec![0u8; pad as usize])?;
            }
            let start = f.stream_position()?;
            data_offsets.push(start);
            f.write_all(data)?;
        }

        for (slot, data_off) in placeholder_offsets.into_iter().zip(data_offsets) {
            f.seek(SeekFrom::Start(slot))?;
            f.write_all(&data_off.to_le_bytes())?;
        }

        Ok(())
    }
}

fn read_u32_le<R: Read>(r: &mut R) -> Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_pck_entries<R: Read>(
    r: &mut R,
    count: usize,
    format_version: u32,
    files_base: u64,
) -> Result<Vec<PckEntry>> {
    let mut entries = Vec::with_capacity(count.min(100_000));
    for _ in 0..count {
        let plen = read_u32_le(r)? as usize;
        if plen > 4096 {
            bail!("Слишком длинный путь в PCK: {plen}");
        }
        let mut pbuf = vec![0u8; plen];
        r.read_exact(&mut pbuf)?;
        let path = String::from_utf8_lossy(&pbuf)
            .trim_end_matches('\0')
            .to_string();
        let mut meta = [0u8; 32];
        r.read_exact(&mut meta)?;
        let offset = u64::from_le_bytes(meta[0..8].try_into()?);
        let size = u64::from_le_bytes(meta[8..16].try_into()?);
        let md5: [u8; 16] = meta[16..32].try_into()?;
        if format_version >= 2 {
            let mut _file_flags = [0u8; 4];
            r.read_exact(&mut _file_flags)?;
        }
        entries.push(PckEntry {
            path,
            offset: if format_version >= 2 {
                files_base.checked_add(offset).ok_or_else(|| anyhow::anyhow!("Переполнение смещения в PCK"))?
            } else {
                offset
            },
            size,
            md5,
        });
    }
    Ok(entries)
}

fn decrypt_pck_directory<R: Read>(
    r: &mut R,
    pck_path: &Path,
    _flags: u32,
) -> Result<Vec<u8>> {
    let mut expected_md5 = [0u8; 16];
    r.read_exact(&mut expected_md5)?;
    let mut len_buf = [0u8; 8];
    r.read_exact(&mut len_buf)?;
    let plain_len = u64::from_le_bytes(len_buf) as usize;
    if plain_len > 512 * 1024 * 1024 {
        bail!("Слишком большой каталог PCK: {plain_len} байт");
    }
    let mut iv = [0u8; 16];
    r.read_exact(&mut iv)?;
    let padded_len = plain_len.div_ceil(16) * 16;
    let mut ciphertext = vec![0u8; padded_len];
    r.read_exact(&mut ciphertext)?;

    let key = find_pck_key(pck_path, &ciphertext, &iv, plain_len, &expected_md5)
        .ok_or_else(|| anyhow::anyhow!(
            "Каталог PCK зашифрован, но ключ шифрования не найден в .exe игры"
        ))?;
    let mut plain = godot_cfb_decrypt(&ciphertext, &iv, &key);
    let digest = Md5::digest(&plain[..plain_len]);
    if digest[..] != expected_md5 {
        bail!("Не удалось расшифровать каталог Godot PCK: MD5 не совпадает");
    }
    plain.truncate(plain_len);
    Ok(plain)
}

fn find_pck_key(
    pck_path: &Path,
    ciphertext: &[u8],
    iv: &[u8; 16],
    plain_len: usize,
    expected_md5: &[u8; 16],
) -> Option<[u8; 32]> {
    if ciphertext.len() < 16 {
        return None;
    }
    let parent = pck_path.parent()?;
    let mut exes: Vec<(u64, std::path::PathBuf)> = Vec::new();
    for entry in WalkDir::new(parent).max_depth(2).into_iter().flatten() {
        if entry.file_type().is_file()
            && entry.path().extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            && let Ok(meta) = entry.metadata()
        {
            exes.push((meta.len(), entry.into_path()));
        }
    }
    exes.sort_by_key(|(len, _)| Reverse(*len));

    for (size, exe_path) in exes {
        if size < 32 || size > 512 * 1024 * 1024 {
            continue;
        }
        let Ok(bytes) = fs::read(&exe_path) else { continue };
        for stride in [16usize, 1usize] {
            let mut offset = 0usize;
            while offset + 32 <= bytes.len() {
                let cipher = Aes256::new(GenericArray::from_slice(&bytes[offset..offset + 32]));
                let mut block = GenericArray::clone_from_slice(iv);
                cipher.encrypt_block(&mut block);
                let mut prefix = [0u8; 16];
                for j in 0..16 {
                    prefix[j] = ciphertext[j] ^ block[j];
                }
                let first_path_len = u32::from_le_bytes(prefix[0..4].try_into().ok()?) as usize;
                if first_path_len >= 4
                    && first_path_len <= 4096
                    && first_path_len % 4 == 0
                {
                    let mut plain = godot_cfb_decrypt(ciphertext, iv, &bytes[offset..offset + 32]);
                    plain.truncate(plain_len);
                    if Md5::digest(&plain)[..] == expected_md5[..] {
                        let mut key = [0u8; 32];
                        key.copy_from_slice(&bytes[offset..offset + 32]);
                        return Some(key);
                    }
                }
                offset += stride;
            }
            // Aligned keys are by far the common case (a normal static array);
            // the byte-by-byte pass is a slow fallback for unusual builds.
            if stride == 1 {
                break;
            }
        }
    }
    None
}

fn godot_cfb_decrypt(ciphertext: &[u8], iv: &[u8; 16], key: &[u8]) -> Vec<u8> {
    let cipher = Aes256::new(GenericArray::from_slice(key));
    let mut prev = GenericArray::clone_from_slice(iv);
    let mut plain = vec![0u8; ciphertext.len()];
    for (i, chunk) in ciphertext.chunks_exact(16).enumerate() {
        let mut stream = prev;
        cipher.encrypt_block(&mut stream);
        for j in 0..16 {
            plain[i * 16 + j] = chunk[j] ^ stream[j];
        }
        prev = GenericArray::clone_from_slice(chunk);
    }
    plain
}

fn is_godot_translatable_property(name: &str) -> bool {
    matches!(
        name,
        "text"
            | "prompt_text"
            | "display_name"
            | "description"
            | "speaker_name"
            | "unique_traits"
            | "vocal_ticks"
            | "title"
            | "title_text"
            | "subtitle_text"
            | "placeholder_text"
            | "tooltip_text"
            | "label"
            | "caption"
            | "dialog_text"
            | "message"
    )
}

struct ResReader<'a> {
    data: &'a [u8],
    pos: usize,
    strings: Vec<String>,
    format_version: u32,
    real_is_double: bool,
}

impl<'a> ResReader<'a> {
    fn ensure(&self, len: usize) -> Result<()> {
        if self.pos.checked_add(len).is_none_or(|end| end > self.data.len()) {
            bail!("Повреждённый бинарный ресурс Godot: чтение за границей файла");
        }
        Ok(())
    }
    fn advance(&mut self, n: usize) -> Result<()> {
        self.ensure(n)?;
        self.pos += n;
        Ok(())
    }
    fn u16(&mut self) -> Result<u16> {
        self.ensure(2)?;
        let n = u16::from_le_bytes(self.data[self.pos..self.pos + 2].try_into()?);
        self.pos += 2;
        Ok(n)
    }
    fn u32(&mut self) -> Result<u32> {
        self.ensure(4)?;
        let n = u32::from_le_bytes(self.data[self.pos..self.pos + 4].try_into()?);
        self.pos += 4;
        Ok(n)
    }
    fn u64(&mut self) -> Result<u64> {
        self.ensure(8)?;
        let n = u64::from_le_bytes(self.data[self.pos..self.pos + 8].try_into()?);
        self.pos += 8;
        Ok(n)
    }
    fn ustr(&mut self) -> Result<String> {
        let len = self.u32()? as usize;
        self.ensure(len)?;
        let value = String::from_utf8_lossy(&self.data[self.pos..self.pos + len])
            .trim_end_matches('\0')
            .to_string();
        self.pos += len;
        Ok(value)
    }
    fn sref(&mut self) -> Result<String> {
        let id = self.u32()?;
        if id & 0x8000_0000 != 0 {
            let len = (id & 0x7fff_ffff) as usize;
            self.ensure(len)?;
            let value = String::from_utf8_lossy(&self.data[self.pos..self.pos + len])
                .trim_end_matches('\0')
                .to_string();
            self.pos += len;
            Ok(value)
        } else {
            self.strings
                .get(id as usize)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("Ссылка на неизвестную строку RSRC: {id}"))
        }
    }
    fn real_size(&self) -> usize {
        if self.real_is_double { 8 } else { 4 }
    }
    fn skip_counted(&mut self, elem_size: usize) -> Result<()> {
        let count = self.u32()? as usize;
        let bytes = count
            .checked_mul(elem_size)
            .ok_or_else(|| anyhow::anyhow!("Переполнение размера массива RSRC"))?;
        self.advance(bytes)
    }

    fn read_variant(&mut self, out: &mut Vec<String>, collect: bool, depth: usize) -> Result<Option<String>> {
        if depth > 64 {
            bail!("Слишком глубокая структура бинарного ресурса Godot");
        }
        let ty = self.u32()?;
        self.read_variant_after_type(ty, out, collect, depth)
    }

    fn read_variant_after_type(
        &mut self,
        ty: u32,
        out: &mut Vec<String>,
        collect: bool,
        depth: usize,
    ) -> Result<Option<String>> {
        let mut top = None;
        match ty {
            1 => {}
            2 | 3 => self.advance(4)?,
            4 => self.advance(self.real_size())?,
            5 => {
                let value = self.ustr()?;
                if collect {
                    out.push(value.clone());
                }
                top = Some(value);
            }
            10 => self.advance(self.real_size() * 2)?,
            11 | 13 | 14 | 50 => self.advance(self.real_size() * 4)?,
            12 => self.advance(self.real_size() * 3)?,
            15 | 18 => self.advance(self.real_size() * 6)?,
            16 => self.advance(self.real_size() * 9)?,
            17 => self.advance(self.real_size() * 12)?,
            20 => self.advance(16)?,
            22 => {
                let names = self.u16()? as usize;
                let mut subnames = self.u16()? as usize & 0x7fff;
                if self.format_version < 3 {
                    subnames += 1;
                }
                for _ in 0..names + subnames {
                    self.sref()?;
                }
            }
            23 => self.advance(4)?,
            24 => {
                let objtype = self.u32()?;
                match objtype {
                    0 => {}
                    1 => {
                        self.ustr()?;
                        self.ustr()?;
                    }
                    2 | 3 => {
                        self.u32()?;
                    }
                    _ => bail!("Неизвестный тип объекта RSRC: {objtype}"),
                }
            }
            26 => {
                let len = self.u32()? & 0x7fff_ffff;
                for _ in 0..len {
                    self.read_variant(&mut Vec::new(), false, depth + 1)?;
                    self.read_variant(out, collect, depth + 1)?;
                }
            }
            30 => {
                let len = self.u32()? & 0x7fff_ffff;
                for _ in 0..len {
                    self.read_variant(out, collect, depth + 1)?;
                }
            }
            31 => {
                let len = self.u32()? as usize;
                self.advance(len + (4 - len % 4) % 4)?;
            }
            32 | 33 => self.skip_counted(4)?,
            34 => {
                let len = self.u32()? as usize;
                for _ in 0..len {
                    let value = self.ustr()?;
                    if collect {
                        out.push(value);
                    }
                }
            }
            35 => {
                let stride = 3 * self.real_size();
                self.skip_counted(stride)?;
            }
            36 => self.skip_counted(16)?,
            37 => {
                let stride = 2 * self.real_size();
                self.skip_counted(stride)?;
            }
            40 | 41 => self.advance(8)?,
            42 | 43 => {}
            44 => {
                let value = self.ustr()?;
                if collect {
                    out.push(value.clone());
                }
                top = Some(value);
            }
            45 => self.advance(8)?,
            46 | 51 => self.advance(16)?,
            47 => self.advance(12)?,
            48 | 49 => self.skip_counted(8)?,
            52 => self.advance(self.real_size() * 16)?,
            53 => {
                let stride = 4 * self.real_size();
                self.skip_counted(stride)?;
            }
            _ => bail!("Неизвестный тип Variant в RSRC: {ty}"),
        }
        Ok(top)
    }
}

#[derive(Default)]
struct GodotSceneBundle {
    names: Vec<String>,
    variants: Vec<Option<String>>,
    nodes: Vec<i32>,
}

impl ResReader<'_> {
    fn read_scene_bundle(&mut self) -> Result<GodotSceneBundle> {
        let dict_type = self.u32()?;
        if dict_type != 26 {
            bail!("Ожидался словарь _bundled у PackedScene, получен тип {dict_type}");
        }
        let count = self.u32()? & 0x7fff_ffff;
        let mut bundle = GodotSceneBundle::default();
        for _ in 0..count {
            let key = self.read_variant(&mut Vec::new(), false, 0)?;
            let value_type = self.u32()?;
            match (key.as_deref(), value_type) {
                (Some("names"), 34) => {
                    let n = self.u32()? as usize;
                    for _ in 0..n {
                        bundle.names.push(self.ustr()?);
                    }
                }
                (Some("variants"), 30) => {
                    let n = self.u32()? & 0x7fff_ffff;
                    for _ in 0..n {
                        bundle.variants.push(self.read_variant(&mut Vec::new(), false, 1)?);
                    }
                }
                (Some("nodes"), 32) => {
                    let n = self.u32()? as usize;
                    for _ in 0..n {
                        bundle.nodes.push(self.u32()? as i32);
                    }
                }
                _ => {
                    self.read_variant_after_type(value_type, &mut Vec::new(), false, 0)?;
                }
            }
        }
        Ok(bundle)
    }
}

impl GodotSceneBundle {
    fn translatable_strings(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut i = 0usize;
        while i + 6 <= self.nodes.len() {
            let property_count = self.nodes[i + 5].max(0) as usize;
            i += 6;
            for _ in 0..property_count {
                if i + 2 > self.nodes.len() {
                    return out;
                }
                let prop_idx = self.nodes[i].max(0) as usize;
                let value_idx = self.nodes[i + 1].max(0) as usize;
                i += 2;
                let Some(prop) = self.names.get(prop_idx) else { continue };
                if !is_godot_translatable_property(prop) {
                    continue;
                }
                if let Some(Some(value)) = self.variants.get(value_idx)
                    && !value.trim().is_empty()
                {
                    out.push((format!("bundle:{prop}"), value.clone()));
                }
            }
            if i >= self.nodes.len() {
                break;
            }
            let group_count = self.nodes[i].max(0) as usize;
            i = i.saturating_add(1 + group_count);
        }
        out
    }
}

pub fn parse_godot_binary_resource_strings(data: &[u8]) -> Result<Vec<(String, String)>> {
    if data.len() < 4 || &data[..4] != b"RSRC" {
        bail!("Не является бинарным ресурсом Godot RSRC");
    }
    let mut h = ResReader {
        data,
        pos: 4,
        strings: Vec::new(),
        format_version: 0,
        real_is_double: false,
    };
    if h.u32()? != 0 {
        bail!("Big-endian RSRC не поддерживается");
    }
    let _use_real64 = h.u32()?;
    let _major = h.u32()?;
    let _minor = h.u32()?;
    let format_version = h.u32()?;
    h.format_version = format_version;

    let _type = h.ustr()?;
    let _import_md_offset = h.u64()?;
    let flags = h.u32()?;
    h.real_is_double = flags & 4 != 0;
    let _uid = h.u64()?;
    if flags & 8 != 0 {
        let _script_class = h.ustr()?;
    }
    for _ in 0..11 {
        h.u32()?;
    }
    let string_count = h.u32()? as usize;
    let mut strings = Vec::with_capacity(string_count.min(10_000));
    for _ in 0..string_count {
        strings.push(h.ustr()?);
    }

    let using_uids = flags & 2 != 0;
    let ext_count = h.u32()? as usize;
    for _ in 0..ext_count {
        let _ext_type = h.ustr()?;
        let _ext_path = h.ustr()?;
        if using_uids {
            h.u64()?;
        }
    }
    let int_count = h.u32()? as usize;
    let mut internal_offsets = Vec::with_capacity(int_count.min(10_000));
    for _ in 0..int_count {
        let _path = h.ustr()?;
        internal_offsets.push(h.u64()? as usize);
    }

    let mut out = Vec::new();
    for (idx, offset) in internal_offsets.iter().enumerate() {
        let mut r = ResReader {
            data,
            pos: *offset,
            strings: strings.clone(),
            format_version,
            real_is_double: flags & 4 != 0,
        };
        let class = r.ustr()?;
        let property_count = r.u32()?;
        for _ in 0..property_count {
            let prop = r.sref()?;
            if prop == "_bundled" {
                let bundle = r
                    .read_scene_bundle()
                    .map_err(|e| anyhow::anyhow!("RSRC {idx} ({class}), свойство _bundled: {e}"))?;
                for (bundle_prop, value) in bundle.translatable_strings() {
                    out.push((format!("{bundle_prop}#{idx}"), value));
                }
                continue;
            }
            let mut values = Vec::new();
            r.read_variant(&mut values, is_godot_translatable_property(&prop), 0)
                .map_err(|e| anyhow::anyhow!("RSRC {idx} ({class}), свойство {prop}: {e}"))?;
            for value in values {
                if !value.trim().is_empty() {
                    out.push((format!("{prop}#{idx}"), value));
                }
            }
        }
    }
    Ok(out)
}

pub fn extract_godot(game_dir: &Path) -> Result<Vec<ExtractedEntry>> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let mut first_pck_error: Option<String> = None;

    // 1. Scan .pck archives
    for entry in WalkDir::new(game_dir).max_depth(3).into_iter().flatten() {
        let p = entry.path();
        if !p.is_file()
            || p.extension().and_then(|e| e.to_str()) != Some("pck")
            || p.file_name().and_then(|s| s.to_str()) == Some("z_kotodama.pck")
        {
            continue;
        }
        let arch = match PckArchive::read_header(p) {
            Ok(a) => a,
            Err(e) => {
                if first_pck_error.is_none() {
                    first_pck_error = Some(e.to_string());
                }
                continue;
            }
        };

        // Exported resources are remapped to hashed .godot/exported/... names.
        // Keep the original .tres/.tscn path for readable scene labels.
        let mut remapped = HashMap::new();
        for fe in &arch.entries {
            if fe.path.ends_with(".remap") && fe.size > 0 && fe.size <= 64 * 1024
                && let Ok(bytes) = arch.read_file_bytes(p, fe)
                && let Ok(txt) = std::str::from_utf8(&bytes)
                && let Some(target) = remap_target(txt)
            {
                let target = target.strip_prefix("res://").unwrap_or(&target).trim_start_matches('/');
                let original = fe.path.trim_end_matches(".remap");
                remapped.insert(target.to_string(), original.to_string());
            }
        }

        for fe in &arch.entries {
            if fe.size == 0 || fe.size > 4 * 1024 * 1024 {
                continue;
            }
            let lower = fe.path.to_ascii_lowercase();
            let scene = remapped.get(&fe.path).cloned().unwrap_or_else(|| fe.path.clone());
            if lower.ends_with(".tscn") || lower.ends_with(".tres") || lower.ends_with(".po") {
                if let Ok(bytes) = arch.read_file_bytes(p, fe)
                    && let Ok(txt) = std::str::from_utf8(&bytes)
                {
                    extract_godot_text_resource(txt, &scene, &mut seen, &mut entries);
                }
            } else if (lower.ends_with(".res") || lower.ends_with(".scn"))
                && let Ok(bytes) = arch.read_file_bytes(p, fe)
                && let Ok(values) = parse_godot_binary_resource_strings(&bytes)
            {
                for (prop, val) in values {
                    if !is_meaningful_godot_text(&prop, &val)
                        || !seen.insert(format!("{scene}:{val}"))
                    {
                        continue;
                    }
                    let is_dialogue = prop.starts_with("text#") || prop.starts_with("dialog_text#");
                    let idx = entries.len();
                    entries.push(ExtractedEntry {
                        id: format!("godot:{scene}:{prop}:{idx}"),
                        source: val,
                        speaker: if is_dialogue { None } else { Some("Интерфейс".into()) },
                        kind: if is_dialogue { "dialogue".into() } else { "ui".into() },
                        scene: scene.clone(),
                    });
                }
            } else if lower.ends_with(".gdc")
                && let Ok(bytes) = arch.read_file_bytes(p, fe)
                && let Ok(values) = extract_gdc_strings(&fe.path, &bytes)
            {
                for val in values {
                    if !seen.insert(format!("gdc:{}:{val}", fe.path)) {
                        continue;
                    }
                    let idx = entries.len();
                    entries.push(ExtractedEntry {
                        id: format!("godot:gdc:{}:{idx}", fe.path),
                        source: val,
                        speaker: None,
                        kind: "ui".into(),
                        scene: fe.path.clone(),
                    });
                }
            }
        }
    }

    // 2. Scan unpacked .tscn / .tres / .po if present
    for entry in WalkDir::new(game_dir).max_depth(6).into_iter().flatten() {
        let p = entry.path();
        if p.is_file()
            && matches!(p.extension().and_then(|e| e.to_str()), Some("tscn" | "tres" | "po"))
            && let Ok(txt) = fs::read_to_string(p)
        {
            let rel = p
                .strip_prefix(game_dir)
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            extract_godot_text_resource(&txt, &rel, &mut seen, &mut entries);
        }
    }

    // quest_log.gdc prefixes the current objective with "[b]ACTIVE TASK[/b]\n".
    // Godot looks up the finished concatenation as one msgid, so translate
    // that combined form for every narrative objective as well.
    let templates: Vec<String> = entries
        .iter()
        .filter(|e| e.scene.ends_with(".gdc") && e.source.ends_with('\n') && e.source.contains("ACTIVE TASK"))
        .map(|e| e.source.clone())
        .collect();
    let objectives: Vec<String> = entries
        .iter()
        .filter(|e| e.scene.starts_with("NarrativeEvents/") && e.kind == "ui" && !e.source.ends_with('\n'))
        .map(|e| e.source.clone())
        .collect();
    for template in &templates {
        for objective in &objectives {
            let source = format!("{template}{objective}");
            if seen.insert(format!("composite:{source}")) {
                let idx = entries.len();
                entries.push(ExtractedEntry {
                    id: format!("godot:composite:active_task:{idx}"),
                    source,
                    speaker: None,
                    kind: "ui".into(),
                    scene: "[composite] ACTIVE TASK".into(),
                });
            }
        }
    }

    if entries.is_empty()
        && let Some(error) = first_pck_error
    {
        bail!("{error}");
    }
    Ok(entries)
}

fn is_meaningful_godot_text(prop: &str, value: &str) -> bool {
    if is_meaningful_text(value) {
        return true;
    }
    // CamelCase product/app names like GutsApp and PreyFinder are real
    // on-screen UI labels but intentionally fail the generic identifier test.
    if prop.starts_with("text") || prop.starts_with("bundle:") {
        let t = value.trim();
        return (3..=80).contains(&t.len())
            && t.chars().all(|c| c.is_ascii_alphanumeric())
            && t.chars().any(|c| c.is_ascii_lowercase())
            && t.chars().filter(|c| c.is_ascii_uppercase()).count() >= 2;
    }
    false
}

fn remap_target(txt: &str) -> Option<String> {
    for line in txt.lines() {
        if let Some(rest) = line.trim().strip_prefix("path=") {
            return Some(rest.trim().trim_matches('"').to_string());
        }
    }
    None
}

fn extract_gdc_strings(gdc_path: &str, data: &[u8]) -> Result<Vec<String>> {
    if data.len() < 12 || &data[..4] != b"GDSC" {
        bail!("Файл не является скомпилированным GDScript (нет сигнатуры GDSC)");
    }
    let raw = zstd::stream::decode_all(&data[12..])?;
    let text = String::from_utf8_lossy(&raw);
    let mut runs = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch == '\u{fffd}' || (ch.is_control() && !matches!(ch, '\n' | '\r' | '\t')) {
            if current.trim().len() >= 3 {
                runs.push(std::mem::take(&mut current));
            }
            current.clear();
        } else {
            current.push(ch);
        }
    }
    if current.trim().len() >= 3 {
        runs.push(current);
    }
    Ok(runs
        .into_iter()
        .filter(|s| looks_like_gdc_user_text(gdc_path, s))
        .collect())
}

fn looks_like_gdc_user_text(gdc_path: &str, s: &str) -> bool {
    let path = gdc_path.replace('\\', "/").to_ascii_lowercase();
    let s = s.trim();
    if path.starts_with("addons/")
        || path.starts_with("assets/")
    {
        return false;
    }
    if path.contains("chat_room") {
        return s == "Do not exceed 500 characters.";
    }
    if s.len() > 1200 || !is_meaningful_text(s) {
        return false;
    }
    let alpha_count = s.chars().filter(|c| c.is_alphabetic()).count();
    let ascii_alpha_count = s.chars().filter(|c| c.is_ascii_alphabetic()).count();
    if alpha_count < 3 || ascii_alpha_count * 2 < alpha_count {
        return false;
    }
    if s.starts_with('%')
        || (s.contains('/') && !s.contains(' '))
        || s.chars().all(|c| c.is_ascii_hexdigit() || c == '#')
        || (!s.chars().any(char::is_whitespace)
            && !s.chars().any(|c| matches!(c, '.' | '!' | '?' | ',' | ':' | '…'))
            && s.chars().next().is_some_and(char::is_lowercase))
    {
        return false;
    }
    if s.contains('_')
        || s.contains('=')
        || s.contains("://")
        || s.contains("\\")
        || s.contains("()")
    {
        return false;
    }
    let low = s.to_ascii_lowercase();
    for marker in [
        "startup",
        "ready:",
        "debug",
        "error",
        "warning",
        "not found",
        "not set",
        "invalid ",
        "failed to",
        "could not",
        "cannot open",
        "spawn_",
        "init ",
        "initializ",
        "settings.",
        "mouse sensitivity",
        "player is",
        "no raycast",
        "attempt ",
        "success!",
        "npcmanager",
        "encountermanager",
    ] {
        if low.contains(marker) {
            return false;
        }
    }
    if low.starts_with("failed ") || low.starts_with("noopnc") || low.starts_with("wander ") {
        return false;
    }
    // Developer log lines commonly look like "ATTEMPT RESOLVE:" or
    // "BOON play_pulse() 1": uppercase tag, colon/parentheses, diagnostics.
    if s.ends_with(':')
        && s.split_whitespace()
            .next()
            .is_some_and(|t| t.len() >= 3 && t.chars().all(|c| c.is_ascii_uppercase()))
    {
        return false;
    }
    true
}

fn extract_godot_text_resource(
    txt: &str,
    scene: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<ExtractedEntry>,
) {
    let prop_re = Regex::new(
        r#"(?m)^\s*(text|placeholder_text|tooltip_text|title|title_text|subtitle_text|display_name|description|label|caption|dialog_text|prompt_text|message)\s*=\s*\"((?:[^\"\\]|\\.)+)\""#,
    )
    .unwrap();
    for cap in prop_re.captures_iter(txt) {
        let prop = &cap[1];
        let val = cap[2].replace("\\\"", "\"").replace("\\n", "\n");
        if is_meaningful_text(&val) && seen.insert(format!("{scene}:{val}")) {
            let idx = out.len();
            out.push(ExtractedEntry {
                id: format!("godot:{scene}:{prop}:{idx}"),
                source: val,
                speaker: if matches!(prop, "text" | "dialog_text") {
                    None
                } else {
                    Some("Интерфейс".into())
                },
                kind: if matches!(prop, "text" | "dialog_text") {
                    "dialogue".into()
                } else {
                    "ui".into()
                },
                scene: scene.into(),
            });
        }
    }
}

pub fn inject_godot(
    game_dir: &Path,
    pairs: &[(String, String)],
    backup_root: Option<&Path>,
) -> Result<InjectionOutcome> {
    let mut dict: HashMap<String, String> = HashMap::new();
    for (s, t) in pairs {
        if !t.trim().is_empty() {
            dict.insert(s.clone(), t.clone());
        }
    }

    let mut po_body = String::from(
        "msgid \"\"\nmsgstr \"\"\n\"Language: ru\\n\"\n\"Content-Type: text/plain; charset=UTF-8\\n\"\n\n",
    );
    for (src, dst) in &dict {
        let s_esc = src.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
        let d_esc = dst.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
        po_body.push_str(&format!("msgid \"{s_esc}\"\nmsgstr \"{d_esc}\"\n\n"));
    }

    // Godot only auto-loads the PCK named after the executable. A sidecar
    // z_kotodama.pck is not mounted by the engine. Instead, put a plain PO
    // beside the game and register it through override.cfg: TranslationServer
    // loads entries from internationalization/locale/translations on startup.
    let po_path = game_dir.join("kotodama_ru.po");
    let po_existed = po_path.is_file();
    if po_existed {
        backup_copy_if_missing(game_dir, &po_path, backup_root)?;
    } else {
        crate::unity::journal_added_file(backup_root, game_dir, &po_path)?;
    }
    fs::write(&po_path, po_body.as_bytes())?;
    let mut files_modified: Vec<String> = Vec::new();
    let mut files_added: Vec<String> = Vec::new();
    if po_existed {
        files_modified.push(po_path.display().to_string());
    } else {
        files_added.push("kotodama_ru.po".to_string());
    }
    let override_cfg = game_dir.join("override.cfg");
    let override_existed = override_cfg.is_file();
    let mut cfg_txt = fs::read_to_string(&override_cfg).unwrap_or_default();
    let mut missing = String::new();
    if !cfg_txt.contains("locale/locale=\"ru\"") {
        missing.push_str("locale/locale=\"ru\"\n");
    }
    if !cfg_txt.contains("locale/translations=") {
        missing.push_str("locale/translations=PackedStringArray(\"res://kotodama_ru.po\")\n");
    }
    if !missing.is_empty() {
        if override_existed {
            backup_copy_if_missing(game_dir, &override_cfg, backup_root)?;
        } else {
            crate::unity::journal_added_file(backup_root, game_dir, &override_cfg)?;
        }
        if !cfg_txt.is_empty() && !cfg_txt.ends_with('\n') {
            cfg_txt.push('\n');
        }
        cfg_txt.push_str("[internationalization]\n");
        cfg_txt.push_str(&missing);
        fs::write(&override_cfg, cfg_txt)?;
        if override_existed {
            files_modified.push(override_cfg.display().to_string());
        } else {
            files_added.push("override.cfg".into());
        }
    }

    Ok(InjectionOutcome {
        files_modified,
        files_added,
        warnings: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn godot_pck_roundtrip_works() {
        let tmp = std::env::temp_dir().join("kotodama_test_godot.pck");
        let _ = fs::remove_file(&tmp);
        PckArchive::write_patch_pck(&tmp, &[("res://hello.txt".into(), b"Privet".to_vec())]).unwrap();
        let arch = PckArchive::read_header(&tmp).unwrap();
        assert_eq!(arch.entries.len(), 1);
        assert_eq!(arch.entries[0].path, "res://hello.txt");
        let payload = arch.read_file_bytes(&tmp, &arch.entries[0]).unwrap();
        assert_eq!(payload, b"Privet");
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn godot_injection_registers_loose_po_translation() {
        let root = std::env::temp_dir().join(format!(
            "kotodama_test_godot_injection_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let first = inject_godot(&root, &[("Hello".into(), "Привет".into())], None).unwrap();
        let po = fs::read_to_string(root.join("kotodama_ru.po")).unwrap();
        assert!(po.contains("msgid \"Hello\""));
        assert!(po.contains("msgstr \"Привет\""));
        let cfg = fs::read_to_string(root.join("override.cfg")).unwrap();
        assert!(cfg.contains("locale/locale=\"ru\""));
        assert!(cfg.contains("locale/translations=PackedStringArray(\"res://kotodama_ru.po\")"));
        assert!(!root.join("z_kotodama.pck").exists());
        assert!(first.files_added.iter().any(|f| f == "kotodama_ru.po"));

        // Re-running injection must not duplicate translation registrations.
        inject_godot(&root, &[("Hello".into(), "Привет".into())], None).unwrap();
        let cfg = fs::read_to_string(root.join("override.cfg")).unwrap();
        assert_eq!(cfg.matches("locale/translations=").count(), 1);
        assert_eq!(cfg.matches("locale/locale=\"ru\"").count(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scene_bundle_picks_only_control_text_properties() {
        let bundle = GodotSceneBundle {
            names: vec!["Label".into(), "text".into(), "script".into()],
            variants: vec![None, Some("Start".into()), Some("res://menu.gd".into())],
            nodes: vec![-1, -1, 0, 0, 0, 2, 1, 1, 2, 2, 0],
        };
        assert_eq!(
            bundle.translatable_strings(),
            vec![("bundle:text".to_string(), "Start".to_string())]
        );
    }

    #[test]
    fn gdc_extracts_user_text_and_skips_debug_lines() {
        let raw = b"STARTUP 01: begin\0Interact\0Open Phone\0Settings.master_volume changed:\0";
        let mut data = b"GDSC".to_vec();
        data.extend_from_slice(&[0u8; 8]);
        data.extend(zstd::stream::encode_all(&raw[..], 3).unwrap());
        let values = extract_gdc_strings("Scripts/GameScene.gdc", &data).unwrap();
        assert!(values.iter().any(|s| s == "Interact"));
        assert!(values.iter().any(|s| s == "Open Phone"));
        assert!(!values.iter().any(|s| s.contains("STARTUP")));
        assert!(!values.iter().any(|s| s.contains("master_volume")));

        let raw = b"Do not exceed 500 characters.\0You are a hungry voracious human predator.\0";
        let mut chat = b"GDSC".to_vec();
        chat.extend_from_slice(&[0u8; 8]);
        chat.extend(zstd::stream::encode_all(&raw[..], 3).unwrap());
        assert_eq!(
            extract_gdc_strings("Scripts/chat_room.gdc", &chat).unwrap(),
            vec!["Do not exceed 500 characters.".to_string()]
        );

        assert!(is_meaningful_godot_text("bundle:text", "GutsApp"));
        assert!(is_meaningful_godot_text("bundle:text", "PreyFinder"));

        let raw = b"Earned \0 CREDX to your account.\0";
        let mut spaced = b"GDSC".to_vec();
        spaced.extend_from_slice(&[0u8; 8]);
        spaced.extend(zstd::stream::encode_all(&raw[..], 3).unwrap());
        let values = extract_gdc_strings("Scripts/Singleton/GameManager.gdc", &spaced).unwrap();
        assert!(values.iter().any(|s| s == "Earned "));
        assert!(values.iter().any(|s| s == " CREDX to your account."));
    }
}
