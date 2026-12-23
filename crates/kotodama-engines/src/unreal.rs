use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
use aes::Aes256;
use anyhow::{bail, Result};
use flate2::read::ZlibDecoder;
use sha1::{Digest, Sha1};
use walkdir::WalkDir;

use crate::types::{backup_copy_if_missing, is_meaningful_text, ExtractedEntry, InjectionOutcome};

const PAK_MAGIC: u32 = 0x5A6F_12E1;
const LOCRES_MAGIC: [u8; 16] = [
    0x0e, 0x14, 0x74, 0x75, 0x67, 0x4a, 0x03, 0xfc, 0x4a, 0x15, 0x90, 0x9d, 0xc3, 0x37, 0x7f, 0x1b,
];

fn find_paks_dir(game_dir: &Path) -> Option<PathBuf> {
    for entry in WalkDir::new(game_dir).max_depth(5).into_iter().flatten() {
        if entry.file_type().is_dir()
            && entry.file_name().to_string_lossy().eq_ignore_ascii_case("paks")
            && entry
                .path()
                .parent()
                .and_then(|p| p.file_name())
                .map(|s| s.to_string_lossy().to_ascii_lowercase().contains("content"))
                .unwrap_or(false)
        {
            return Some(entry.into_path());
        }
    }
    None
}

pub fn load_aes_key(game_dir: &Path, keys_map: &HashMap<String, String>) -> Option<[u8; 32]> {
    let mut raw_hex: Option<String> = None;

    for fname in ["aes_key.txt", "aes.key", "key.txt", "aeskey.txt"] {
        let cand = game_dir.join(fname);
        if cand.is_file()
            && let Ok(s) = fs::read_to_string(&cand)
            && s.trim().len() >= 64
        {
            raw_hex = Some(s.trim().to_string());
            break;
        }
    }
    if raw_hex.is_none() {
        let gd_low = game_dir.to_string_lossy().to_lowercase();
        for (k, v) in keys_map {
            if gd_low.contains(&k.to_lowercase()) {
                raw_hex = Some(v.clone());
                break;
            }
        }
    }

    let s = raw_hex?;
    let hex_clean = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    if hex_clean.len() < 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&hex_clean[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn aes256_ecb_decrypt(data: &mut [u8], key: &[u8; 32]) {
    let cipher = Aes256::new(GenericArray::from_slice(key));
    for chunk in data.chunks_exact_mut(16) {
        let block = GenericArray::from_mut_slice(chunk);
        cipher.decrypt_block(block);
    }
}

fn read_fstring(data: &[u8], pos: &mut usize) -> Result<String> {
    if *pos + 4 > data.len() {
        bail!("Unexpected EOF reading FString length");
    }
    let len = i32::from_le_bytes(data[*pos..*pos + 4].try_into()?);
    *pos += 4;
    if len == 0 {
        return Ok(String::new());
    }
    if len < 0 {
        let chars = (-len) as usize;
        let byte_len = chars * 2;
        if *pos + byte_len > data.len() {
            bail!("Unexpected EOF reading UTF-16 FString");
        }
        let u16s: Vec<u16> = data[*pos..*pos + byte_len]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        *pos += byte_len;
        let trimmed = u16s.strip_suffix(&[0]).unwrap_or(&u16s);
        Ok(String::from_utf16_lossy(trimmed))
    } else {
        let byte_len = len as usize;
        if *pos + byte_len > data.len() {
            bail!("Unexpected EOF reading UTF-8 FString");
        }
        let raw = &data[*pos..*pos + byte_len];
        *pos += byte_len;
        let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);
        Ok(String::from_utf8_lossy(trimmed).into_owned())
    }
}

fn write_fstring(buf: &mut Vec<u8>, s: &str) {
    if s.is_empty() {
        buf.extend_from_slice(&0i32.to_le_bytes());
        return;
    }
    if s.is_ascii() {
        let len = (s.len() + 1) as i32;
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
    } else {
        // UTF-16LE for full Cyrillic reliability in Unreal Engine .locres
        let u16s: Vec<u16> = s.encode_utf16().collect();
        let neg_len = -((u16s.len() + 1) as i32);
        buf.extend_from_slice(&neg_len.to_le_bytes());
        for w in u16s {
            buf.extend_from_slice(&w.to_le_bytes());
        }
        buf.extend_from_slice(&0u16.to_le_bytes());
    }
}

// ---------------------------------------------------------------------------
// Unreal Engine .locres parser & patch builder
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct LocresFile {
    pub raw_original: Vec<u8>,
    pub version: u8,
    pub string_table_offset: usize,
    pub strings: Vec<String>,
}

impl LocresFile {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 25 || data[..16] != LOCRES_MAGIC {
            bail!("Неверная сигнатура .locres");
        }
        let version = data[16];
        let mut pos = 17usize;

        let string_table_offset = if version >= 1 {
            let off = u64::from_le_bytes(data[pos..pos + 8].try_into()?) as usize;
            off
        } else {
            // Version 0 stores entries sequentially; scan from pos
            pos
        };

        let strings = if version >= 1 && string_table_offset + 4 <= data.len() {
            pos = string_table_offset;
            let count = u32::from_le_bytes(data[pos..pos + 4].try_into()?) as usize;
            pos += 4;
            let mut out = Vec::with_capacity(count.min(200_000));
            for _ in 0..count {
                let s = read_fstring(data, &mut pos)?;
                if version >= 2 && pos + 4 <= data.len() {
                    pos += 4; // ref_count
                }
                out.push(s);
            }
            out
        } else {
            Vec::new()
        };

        Ok(Self {
            raw_original: data.to_vec(),
            version,
            string_table_offset,
            strings,
        })
    }

    /// Rebuild `.locres` cleanly preserving namespace hash indices and replacing localized string table.
    pub fn rebuild_with_translations(&self, translations: &HashMap<usize, String>) -> Vec<u8> {
        if self.version == 0 || self.string_table_offset <= 25 || self.string_table_offset > self.raw_original.len() {
            return self.raw_original.clone();
        }
        let mut out = Vec::with_capacity(self.raw_original.len() + 4096);
        out.extend_from_slice(&self.raw_original[..self.string_table_offset]);
        out.extend_from_slice(&(self.strings.len() as u32).to_le_bytes());

        for (idx, orig) in self.strings.iter().enumerate() {
            let text = translations
                .get(&idx)
                .filter(|t| !t.trim().is_empty())
                .unwrap_or(orig);
            write_fstring(&mut out, text);
            if self.version >= 2 {
                // Keep ref_count >= 1
                out.extend_from_slice(&1u32.to_le_bytes());
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust Unreal `.pak` reader (v3..v11) and v3 patch writer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct PakEntryMeta {
    pub path: String,
    pub offset: u64,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub compression_method: u32,
    pub encrypted: bool,
    pub header_size_on_disk: u64,
}

pub fn read_pak_locres_files(pak_path: &Path, aes_key: Option<&[u8; 32]>) -> Result<Vec<(String, Vec<u8>)>> {
    let mut f = File::open(pak_path)?;
    let file_len = f.metadata()?.len();
    if file_len < 64 {
        return Ok(Vec::new());
    }

    // Search standard footer sizes: v3 (44 B), v4-v7 (45 B), v8a (45+128), v8b (45+160), v9+ (45+160+1)
    let mut found_footer: Option<(u32, u64, u64, bool)> = None;
    for footer_sz in [44u64, 45, 173, 205, 206, 237, 238] {
        if file_len < footer_sz {
            continue;
        }
        f.seek(SeekFrom::End(-(footer_sz as i64)))?;
        let mut fbuf = vec![0u8; footer_sz as usize];
        f.read_exact(&mut fbuf)?;
        // In UE4/UE5 footer: [enc_guid:16][encrypted_index:1][magic:4][ver:4][idx_off:8][idx_size:8][idx_hash:20]...
        // Check magic at offset 0 (v3 without guid), 1 (enc_flag + magic), or 17 (guid + enc_flag + magic)
        for magic_off in [0usize, 1, 16, 17] {
            if magic_off + 24 <= fbuf.len()
                && u32::from_le_bytes(fbuf[magic_off..magic_off + 4].try_into()?) == PAK_MAGIC
            {
                let encrypted_index = magic_off > 0 && fbuf[magic_off - 1] != 0;
                let ver = u32::from_le_bytes(fbuf[magic_off + 4..magic_off + 8].try_into()?);
                let idx_off = u64::from_le_bytes(fbuf[magic_off + 8..magic_off + 16].try_into()?);
                let idx_size = u64::from_le_bytes(fbuf[magic_off + 16..magic_off + 24].try_into()?);
                if idx_off < file_len && idx_size > 0 && idx_off + idx_size <= file_len {
                    found_footer = Some((ver, idx_off, idx_size, encrypted_index));
                    break;
                }
            }
        }
        if found_footer.is_some() {
            break;
        }
    }

    let Some((ver, idx_off, idx_size, encrypted_index)) = found_footer else {
        return Ok(Vec::new());
    };

    f.seek(SeekFrom::Start(idx_off))?;
    let mut idx_bytes = vec![0u8; idx_size as usize];
    f.read_exact(&mut idx_bytes)?;
    if encrypted_index {
        let Some(key) = aes_key else {
            bail!("Архив {} зашифрован (требуется AES-256 ключ)", pak_path.display());
        };
        aes256_ecb_decrypt(&mut idx_bytes, key);
    }

    let mut pos = 0usize;
    let mount_point = read_fstring(&idx_bytes, &mut pos)?;
    if pos + 4 > idx_bytes.len() {
        return Ok(Vec::new());
    }
    let entry_count = u32::from_le_bytes(idx_bytes[pos..pos + 4].try_into()?) as usize;
    pos += 4;

    let mut out = Vec::new();
    // Classic index format (ver <= 9) sequential scan
    if ver <= 9 {
        for _ in 0..entry_count.min(200_000) {
            if pos >= idx_bytes.len() {
                break;
            }
            let rel_path = read_fstring(&idx_bytes, &mut pos)?;
            if pos + 48 > idx_bytes.len() {
                break;
            }
            let offset = u64::from_le_bytes(idx_bytes[pos..pos + 8].try_into()?);
            let comp_sz = u64::from_le_bytes(idx_bytes[pos + 8..pos + 16].try_into()?);
            let uncomp_sz = u64::from_le_bytes(idx_bytes[pos + 16..pos + 24].try_into()?);
            let comp_method = u32::from_le_bytes(idx_bytes[pos + 24..pos + 28].try_into()?);
            pos += 28 + 20; // hash(20)
            let mut compressed_blocks = Vec::new();
            if comp_method != 0 && pos + 4 <= idx_bytes.len() {
                let cnt = u32::from_le_bytes(idx_bytes[pos..pos + 4].try_into()?) as usize;
                pos += 4;
                for _ in 0..cnt.min(16_384) {
                    if pos + 16 > idx_bytes.len() {
                        break;
                    }
                    let blk_start = u64::from_le_bytes(idx_bytes[pos..pos + 8].try_into()?);
                    let blk_end = u64::from_le_bytes(idx_bytes[pos + 8..pos + 16].try_into()?);
                    pos += 16;
                    if blk_end >= blk_start {
                        compressed_blocks.push((blk_start, blk_end));
                    }
                }
            }
            let mut encrypted = false;
            if pos + 5 <= idx_bytes.len() {
                encrypted = idx_bytes[pos] != 0;
                pos += 1 + 4; // encrypted flag + block_size
            }

            let full_rel = format!(
                "{}{}",
                mount_point.trim_start_matches("../../../"),
                rel_path
            );
            let low = full_rel.to_ascii_lowercase();
            if low.ends_with(".locres") && (low.contains("/en/") || low.contains("/en-us/") || low.contains("/en-gb/") || low.ends_with("/game.locres")) {
                let entry_hdr_sz = 28 + 20 + 1 + 4
                    + if comp_method != 0 {
                        4 + (compressed_blocks.len() as u64) * 16
                    } else {
                        0
                    };
                if comp_method == 1 && !compressed_blocks.is_empty() {
                    let mut dec = Vec::with_capacity(uncomp_sz as usize);
                    let mut all_ok = true;
                    for (blk_start, blk_end) in &compressed_blocks {
                        let abs_off = if *blk_start >= offset {
                            *blk_start
                        } else {
                            offset + *blk_start
                        };
                        let blk_len = blk_end - blk_start;
                        let aligned_len = if encrypted { ((blk_len + 15) & !15) as usize } else { blk_len as usize };
                        let mut blk_buf = vec![0u8; aligned_len];
                        if f.seek(SeekFrom::Start(abs_off)).is_err() || f.read_exact(&mut blk_buf).is_err() {
                            all_ok = false;
                            break;
                        }
                        if encrypted && let Some(k) = aes_key {
                            aes256_ecb_decrypt(&mut blk_buf, k);
                        }
                        blk_buf.truncate(blk_len as usize);
                        if ZlibDecoder::new(&blk_buf[..]).read_to_end(&mut dec).is_err() {
                            all_ok = false;
                            break;
                        }
                    }
                    if all_ok && !dec.is_empty() {
                        out.push((full_rel, dec));
                    }
                } else {
                    f.seek(SeekFrom::Start(offset + entry_hdr_sz))?;
                    let aligned_len = if encrypted {
                        ((comp_sz + 15) & !15) as usize
                    } else {
                        comp_sz as usize
                    };
                    let mut payload = vec![0u8; aligned_len];
                    if f.read_exact(&mut payload).is_ok() {
                        if encrypted && let Some(k) = aes_key {
                            aes256_ecb_decrypt(&mut payload, k);
                        }
                        payload.truncate(comp_sz as usize);
                        if comp_method == 1 {
                            let mut dec = Vec::with_capacity(uncomp_sz as usize);
                            if ZlibDecoder::new(&payload[..]).read_to_end(&mut dec).is_ok() {
                                out.push((full_rel, dec));
                            }
                        } else if comp_method == 0 {
                            out.push((full_rel, payload));
                        }
                    }
                }
            }
        }
    }

    // Prefer explicit English `.locres` when a pak ships multiple locales (`en/Game.locres`, `ru/Game.locres`, ...)
    let has_en = out.iter().any(|(p, _)| {
        let l = p.to_ascii_lowercase();
        l.contains("/en/") || l.contains("/en-us/") || l.contains("/en-gb/")
    });
    if has_en {
        out.retain(|(p, _)| {
            let l = p.to_ascii_lowercase();
            l.contains("/en/") || l.contains("/en-us/") || l.contains("/en-gb/")
        });
    }

    Ok(out)
}

/// Write a clean Unreal Engine `.pak` v3 mod archive (loaded seamlessly by UE4/UE5 via `~mods/`).
pub fn write_patch_pak_v3(out_path: &Path, mount_point: &str, files: &[(String, Vec<u8>)]) -> Result<()> {
    let mut f = File::create(out_path)?;
    let mut records: Vec<(String, u64, u64, [u8; 20])> = Vec::with_capacity(files.len());

    for (rel_path, data) in files {
        let offset = f.stream_position()?;
        let hash: [u8; 20] = Sha1::digest(data).into();
        // Per-file entry header (53 bytes for v3 uncompressed)
        f.write_all(&0u64.to_le_bytes())?; // offset (0 in entry header)
        f.write_all(&(data.len() as u64).to_le_bytes())?;
        f.write_all(&(data.len() as u64).to_le_bytes())?;
        f.write_all(&0u32.to_le_bytes())?; // compression = None
        f.write_all(&hash)?;
        f.write_all(&0u8.to_le_bytes())?; // encrypted = false
        f.write_all(&0u32.to_le_bytes())?; // compression block size = 0
        f.write_all(data)?;
        records.push((rel_path.clone(), offset, data.len() as u64, hash));
    }

    let index_offset = f.stream_position()?;
    let mut idx_buf = Vec::new();
    write_fstring(&mut idx_buf, mount_point);
    idx_buf.extend_from_slice(&(records.len() as u32).to_le_bytes());
    for (rel, offset, size, hash) in &records {
        write_fstring(&mut idx_buf, rel);
        idx_buf.extend_from_slice(&offset.to_le_bytes());
        idx_buf.extend_from_slice(&size.to_le_bytes());
        idx_buf.extend_from_slice(&size.to_le_bytes());
        idx_buf.extend_from_slice(&0u32.to_le_bytes());
        idx_buf.extend_from_slice(hash);
        idx_buf.push(0u8);
        idx_buf.extend_from_slice(&0u32.to_le_bytes());
    }

    let idx_hash: [u8; 20] = Sha1::digest(&idx_buf).into();
    f.write_all(&idx_buf)?;

    // Footer v3 (44 bytes)
    f.write_all(&PAK_MAGIC.to_le_bytes())?;
    f.write_all(&3u32.to_le_bytes())?;
    f.write_all(&index_offset.to_le_bytes())?;
    f.write_all(&(idx_buf.len() as u64).to_le_bytes())?;
    f.write_all(&idx_hash)?;

    Ok(())
}

pub fn extract_unreal(game_dir: &Path) -> Result<Vec<ExtractedEntry>> {
    let Some(paks_dir) = find_paks_dir(game_dir) else {
        bail!("Папка Content/Paks для Unreal Engine не найдена");
    };
    let aes_key = load_aes_key(game_dir, &HashMap::new());
    let mut entries = Vec::new();
    let mut seen = HashSet::new();

    for entry in fs::read_dir(&paks_dir)? {
        let p = entry?.path();
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
        if !p.is_file() || !name.ends_with(".pak") || name.ends_with("_P.pak") {
            continue;
        }
        if let Ok(loc_files) = read_pak_locres_files(&p, aes_key.as_ref()) {
            for (loc_path, raw) in loc_files {
                if let Ok(loc) = LocresFile::parse(&raw) {
                    for (idx, s) in loc.strings.iter().enumerate() {
                        if is_meaningful_text(s) && seen.insert(format!("{loc_path}#{idx}")) {
                            entries.push(ExtractedEntry {
                                id: format!("{loc_path}#{idx}"),
                                source: s.clone(),
                                speaker: None,
                                kind: if s.len() > 30 { "dialogue".into() } else { "ui".into() },
                                scene: loc_path.clone(),
                            });
                        }
                    }
                }
            }
        }
    }

    Ok(entries)
}

pub fn inject_unreal(
    game_dir: &Path,
    id_to_tr: &HashMap<String, String>,
    backup_root: Option<&Path>,
) -> Result<InjectionOutcome> {
    let Some(paks_dir) = find_paks_dir(game_dir) else {
        bail!("Папка Content/Paks не найдена");
    };
    let aes_key = load_aes_key(game_dir, &HashMap::new());
    let mut pak_payloads: Vec<(String, Vec<u8>)> = Vec::new();

    for entry in fs::read_dir(&paks_dir)? {
        let p = entry?.path();
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
        if !p.is_file() || !name.ends_with(".pak") || name.ends_with("_P.pak") {
            continue;
        }
        if let Ok(loc_files) = read_pak_locres_files(&p, aes_key.as_ref()) {
            for (loc_path, raw) in loc_files {
                if let Ok(loc) = LocresFile::parse(&raw) {
                    let mut idx_map = HashMap::new();
                    for idx in 0..loc.strings.len() {
                        let key = format!("{loc_path}#{idx}");
                        if let Some(tr) = id_to_tr.get(&key) {
                            idx_map.insert(idx, tr.clone());
                        }
                    }
                    let rebuilt = loc.rebuild_with_translations(&idx_map);
                    let ru_path = loc_path
                        .replace("/en/", "/ru/")
                        .replace("/en-US/", "/ru/")
                        .replace("/en-GB/", "/ru/");
                    pak_payloads.push((loc_path.clone(), rebuilt.clone()));
                    if ru_path != loc_path && !pak_payloads.iter().any(|(p, _)| p == &ru_path) {
                        pak_payloads.push((ru_path, rebuilt));
                    }
                }
            }
        }
    }

    if pak_payloads.is_empty() {
        bail!("Не удалось найти исходные .locres в .pak архивах игры");
    }

    let mods_dir = paks_dir.join("~mods");
    fs::create_dir_all(&mods_dir)?;
    let out_pak = mods_dir.join("z_Kotodama_P.pak");
    let out_existed = out_pak.is_file();
    if out_existed {
        backup_copy_if_missing(game_dir, &out_pak, backup_root)?;
    } else {
        crate::unity::journal_added_file(backup_root, game_dir, &out_pak)?;
    }
    write_patch_pak_v3(&out_pak, "../../../", &pak_payloads)?;

    let rel = out_pak
        .strip_prefix(game_dir)
        .map(|r| r.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| "Content/Paks/~mods/z_Kotodama_P.pak".into());

    let (files_modified, files_added) = if out_existed {
        (vec![rel], Vec::new())
    } else {
        (Vec::new(), vec![rel])
    };
    Ok(InjectionOutcome { files_modified, files_added, warnings: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreal_locres_and_pak_v3_roundtrip() {
        // Build minimal v2 .locres in memory
        let mut loc = Vec::new();
        loc.extend_from_slice(&LOCRES_MAGIC);
        loc.push(2u8); // version 2
        let str_table_off = 29u64;
        loc.extend_from_slice(&str_table_off.to_le_bytes());
        loc.extend_from_slice(&0u32.to_le_bytes()); // entries count = 0
        // string table at offset 29
        loc.extend_from_slice(&1u32.to_le_bytes());
        write_fstring(&mut loc, "New Game");
        loc.extend_from_slice(&1u32.to_le_bytes());

        let parsed = LocresFile::parse(&loc).unwrap();
        assert_eq!(parsed.strings, vec!["New Game"]);
        let mut tr_map = HashMap::new();
        tr_map.insert(0usize, "Новая игра".to_string());
        let rebuilt = parsed.rebuild_with_translations(&tr_map);

        let tmp = std::env::temp_dir().join("kotodama_test_ue.pak");
        let _ = fs::remove_file(&tmp);
        write_patch_pak_v3(&tmp, "../../../", &[("Game/Localization/Game/en/Game.locres".into(), rebuilt)]).unwrap();
        let files = read_pak_locres_files(&tmp, None).unwrap();
        assert_eq!(files.len(), 1);
        let parsed2 = LocresFile::parse(&files[0].1).unwrap();
        assert_eq!(parsed2.strings, vec!["Новая игра"]);
        let _ = fs::remove_file(&tmp);
    }
}
