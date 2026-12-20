use crate::config::AppConfig;
use memmap2::Mmap;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const VEC_MAGIC: &[u8; 8] = b"RATAEMB1";
const IDX_MAGIC: &[u8; 8] = b"RATAIDX1";
const FORMAT_VERSION: u32 = 1;
const VEC_HEADER_LEN: usize = 64;
const IDX_HEADER_LEN: usize = 16;
const SLOT_META_LEN: usize = 16;

#[allow(dead_code)]
const FLAG_TOMBSTONE: u16 = 0;
const FLAG_LIVE: u16 = 1;

const IDX_OP_DELETE: u8 = 0;
const IDX_OP_PUT: u8 = 1;

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct EmbeddingDbStats {
    pub dir: PathBuf,
    pub dim: usize,
    pub live_count: usize,
    pub total_slots: usize,
    pub vec_file_bytes: u64,
    pub idx_file_bytes: u64,
}

/// Custom memory-mapped `int8` embedding database for fast local storage and scoring.
///
/// Layout inside `dir`:
/// - `embeddings.vec`: 64-byte header followed by fixed-stride `(16 + dim)`-byte records
///   storing `[key_hash: u64, id_len: u16, flags: u16, scale: f32, vec: [i8; dim]]`.
/// - `embeddings.idx`: append-only key index mapping variable-length article IDs to slot IDs.
///
/// Each vector uses symmetric per-vector `int8` quantization (`x_i ≈ scale * q_i`),
/// giving 4× compression over fp32 with >0.9999 cosine fidelity and fast MRL prefix slicing.
pub struct Int8EmbeddingDb {
    dir: PathBuf,
    vec_path: PathBuf,
    idx_path: PathBuf,
    dim: usize,
    model_hash: u64,
    slot_stride: usize,
    slot_count: usize,
    live_count: usize,
    mmap: Option<Mmap>,
    id_to_slot: HashMap<String, u32>,
    slot_to_id: Vec<Option<String>>,
}

#[allow(dead_code)]
impl Int8EmbeddingDb {
    pub fn default_dir() -> PathBuf {
        AppConfig::get_data_dir().join("embeddings")
    }

    pub fn open(dir: &Path, dim: usize, model_tag: &str) -> Result<Self, String> {
        if dim == 0 || dim % 4 != 0 {
            return Err(format!("Embedding dim must be a positive multiple of 4, got {dim}"));
        }
        fs::create_dir_all(dir)
            .map_err(|e| format!("Failed to create embedding db dir {}: {e}", dir.display()))?;

        let vec_path = dir.join("embeddings.vec");
        let idx_path = dir.join("embeddings.idx");
        let model_hash = fnv1a_64(model_tag.as_bytes());
        let slot_stride = SLOT_META_LEN + dim;

        let mut db = Self {
            dir: dir.to_path_buf(),
            vec_path,
            idx_path,
            dim,
            model_hash,
            slot_stride,
            slot_count: 0,
            live_count: 0,
            mmap: None,
            id_to_slot: HashMap::new(),
            slot_to_id: Vec::new(),
        };

        if db.vec_path.is_file() && db.idx_path.is_file() {
            if !db.try_load_existing()? {
                db.init_empty_files()?;
            }
        } else {
            db.init_empty_files()?;
        }

        db.remap()?;
        Ok(db)
    }

    fn init_empty_files(&mut self) -> Result<(), String> {
        self.slot_count = 0;
        self.live_count = 0;
        self.id_to_slot.clear();
        self.slot_to_id.clear();

        let mut vf = File::create(&self.vec_path)
            .map_err(|e| format!("Failed to create {}: {e}", self.vec_path.display()))?;
        vf.write_all(&self.encode_vec_header())
            .map_err(|e| format!("Failed to write vec header: {e}"))?;
        vf.flush()
            .map_err(|e| format!("Failed to flush vec header: {e}"))?;

        let mut idxf = File::create(&self.idx_path)
            .map_err(|e| format!("Failed to create {}: {e}", self.idx_path.display()))?;
        idxf.write_all(&self.encode_idx_header())
            .map_err(|e| format!("Failed to write idx header: {e}"))?;
        idxf.flush()
            .map_err(|e| format!("Failed to flush idx header: {e}"))?;

        Ok(())
    }

    fn encode_vec_header(&self) -> [u8; VEC_HEADER_LEN] {
        let mut h = [0u8; VEC_HEADER_LEN];
        h[0..8].copy_from_slice(VEC_MAGIC);
        h[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        h[12..16].copy_from_slice(&(self.dim as u32).to_le_bytes());
        h[16..24].copy_from_slice(&self.model_hash.to_le_bytes());
        h[24..32].copy_from_slice(&(self.slot_count as u64).to_le_bytes());
        h[32..40].copy_from_slice(&(self.live_count as u64).to_le_bytes());
        h[40..44].copy_from_slice(&1u32.to_le_bytes()); // quant_mode = 1 (symmetric per-vector int8)
        h
    }

    fn encode_idx_header(&self) -> [u8; IDX_HEADER_LEN] {
        let mut h = [0u8; IDX_HEADER_LEN];
        h[0..8].copy_from_slice(IDX_MAGIC);
        h[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        h[12..16].copy_from_slice(&(self.dim as u32).to_le_bytes());
        h
    }

    /// Returns `Ok(true)` if existing files match `(dim, model_hash)` and loaded cleanly,
    /// or `Ok(false)` if they are from a different model/dimension and should be reset.
    fn try_load_existing(&mut self) -> Result<bool, String> {
        let mut vf = File::open(&self.vec_path)
            .map_err(|e| format!("Failed to open {}: {e}", self.vec_path.display()))?;
        let mut hdr = [0u8; VEC_HEADER_LEN];
        if vf.read_exact(&mut hdr).is_err() {
            return Ok(false);
        }
        if &hdr[0..8] != VEC_MAGIC {
            return Ok(false);
        }
        let version = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
        let dim = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as usize;
        let model_hash = u64::from_le_bytes(hdr[16..24].try_into().unwrap());
        if version != FORMAT_VERSION || dim != self.dim || model_hash != self.model_hash {
            return Ok(false);
        }

        let file_len = vf
            .metadata()
            .map_err(|e| format!("stat vec file: {e}"))?
            .len() as usize;
        let max_slots_in_file = file_len.saturating_sub(VEC_HEADER_LEN) / self.slot_stride;
        let header_slots = u64::from_le_bytes(hdr[24..32].try_into().unwrap()) as usize;
        self.slot_count = header_slots.min(max_slots_in_file);

        // Replay index file.
        let idxf = File::open(&self.idx_path)
            .map_err(|e| format!("Failed to open {}: {e}", self.idx_path.display()))?;
        let mut reader = BufReader::new(idxf);
        let mut idx_hdr = [0u8; IDX_HEADER_LEN];
        if reader.read_exact(&mut idx_hdr).is_err() {
            return Ok(false);
        }
        if &idx_hdr[0..8] != IDX_MAGIC {
            return Ok(false);
        }

        self.id_to_slot.clear();
        self.slot_to_id = vec![None; self.slot_count];
        let mut entry_hdr = [0u8; 8];
        let mut id_buf = Vec::new();
        while reader.read_exact(&mut entry_hdr).is_ok() {
            let op = entry_hdr[0];
            let id_len = u16::from_le_bytes([entry_hdr[2], entry_hdr[3]]) as usize;
            let slot = u32::from_le_bytes(entry_hdr[4..8].try_into().unwrap());
            id_buf.resize(id_len, 0);
            if reader.read_exact(&mut id_buf).is_err() {
                break; // Ignore a partial trailing entry after an unclean shutdown.
            }
            let Ok(id) = String::from_utf8(id_buf.clone()) else {
                continue;
            };
            let slot_usize = slot as usize;
            if slot_usize >= self.slot_count {
                continue;
            }
            match op {
                IDX_OP_PUT => {
                    if let Some(prev_slot) = self.id_to_slot.insert(id.clone(), slot) {
                        if prev_slot != slot && (prev_slot as usize) < self.slot_to_id.len() {
                            self.slot_to_id[prev_slot as usize] = None;
                        }
                    }
                    self.slot_to_id[slot_usize] = Some(id);
                }
                IDX_OP_DELETE => {
                    if let Some(old_slot) = self.id_to_slot.remove(&id) {
                        if (old_slot as usize) < self.slot_to_id.len() {
                            self.slot_to_id[old_slot as usize] = None;
                        }
                    }
                }
                _ => {}
            }
        }

        self.live_count = self.id_to_slot.len();
        Ok(true)
    }

    fn remap(&mut self) -> Result<(), String> {
        let vf = File::open(&self.vec_path)
            .map_err(|e| format!("Failed to open vec file for mmap: {e}"))?;
        let len = vf.metadata().map_err(|e| format!("stat vec file: {e}"))?.len();
        if len >= VEC_HEADER_LEN as u64 {
            let map = unsafe {
                Mmap::map(&vf).map_err(|e| format!("Failed to mmap vec file: {e}"))?
            };
            self.mmap = Some(map);
        } else {
            self.mmap = None;
        }
        Ok(())
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    pub fn len(&self) -> usize {
        self.live_count
    }

    pub fn is_empty(&self) -> bool {
        self.live_count == 0
    }

    pub fn contains(&self, id: &str) -> bool {
        self.id_to_slot.contains_key(id)
    }

    pub fn embedded_ids(&self) -> HashSet<String> {
        self.id_to_slot.keys().cloned().collect()
    }

    pub fn stats(&self) -> EmbeddingDbStats {
        let vec_file_bytes = fs::metadata(&self.vec_path).map(|m| m.len()).unwrap_or(0);
        let idx_file_bytes = fs::metadata(&self.idx_path).map(|m| m.len()).unwrap_or(0);
        EmbeddingDbStats {
            dir: self.dir.clone(),
            dim: self.dim,
            live_count: self.live_count,
            total_slots: self.slot_count,
            vec_file_bytes,
            idx_file_bytes,
        }
    }

    /// Upsert a batch of `(article_id, f32_embedding)` pairs into the `int8` store.
    pub fn put_batch(&mut self, items: &[(&str, &[f32])]) -> Result<usize, String> {
        if items.is_empty() {
            return Ok(0);
        }
        // Release existing mmap before mutating/growing the backing file.
        self.mmap = None;

        let mut vf = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.vec_path)
            .map_err(|e| format!("Failed to open vec file for writing: {e}"))?;
        let mut idxf = BufWriter::new(
            OpenOptions::new()
                .append(true)
                .open(&self.idx_path)
                .map_err(|e| format!("Failed to open idx file for append: {e}"))?,
        );

        let mut record_buf = vec![0u8; self.slot_stride];
        let mut q_buf = vec![0i8; self.dim];
        let mut written = 0usize;

        for &(id, vec_f32) in items {
            if vec_f32.len() < self.dim {
                return Err(format!(
                    "Embedding for '{id}' has length {}, expected at least {}",
                    vec_f32.len(),
                    self.dim
                ));
            }
            if id.len() > u16::MAX as usize {
                return Err(format!("Article id too long ({} bytes)", id.len()));
            }

            let scale = quantize_symmetric_i8(&vec_f32[..self.dim], &mut q_buf);
            let key_hash = fnv1a_64(id.as_bytes());

            let (slot, is_new) = if let Some(&existing) = self.id_to_slot.get(id) {
                (existing as usize, false)
            } else {
                let s = self.slot_count;
                self.slot_count += 1;
                self.live_count += 1;
                self.id_to_slot.insert(id.to_string(), s as u32);
                self.slot_to_id.push(Some(id.to_string()));
                (s, true)
            };

            record_buf[0..8].copy_from_slice(&key_hash.to_le_bytes());
            record_buf[8..10].copy_from_slice(&(id.len() as u16).to_le_bytes());
            record_buf[10..12].copy_from_slice(&FLAG_LIVE.to_le_bytes());
            record_buf[12..16].copy_from_slice(&scale.to_le_bytes());
            for d in 0..self.dim {
                record_buf[SLOT_META_LEN + d] = q_buf[d] as u8;
            }

            let offset = (VEC_HEADER_LEN + slot * self.slot_stride) as u64;
            vf.seek(SeekFrom::Start(offset))
                .map_err(|e| format!("Seek vec slot {slot}: {e}"))?;
            vf.write_all(&record_buf)
                .map_err(|e| format!("Write vec slot {slot}: {e}"))?;

            if is_new {
                write_idx_entry(&mut idxf, IDX_OP_PUT, slot as u32, id)?;
            }
            written += 1;
        }

        // Persist updated header counts.
        vf.seek(SeekFrom::Start(0))
            .map_err(|e| format!("Seek vec header: {e}"))?;
        vf.write_all(&self.encode_vec_header())
            .map_err(|e| format!("Write vec header: {e}"))?;
        vf.flush().map_err(|e| format!("Flush vec file: {e}"))?;
        idxf.flush().map_err(|e| format!("Flush idx file: {e}"))?;
        drop(vf);
        drop(idxf);

        self.remap()?;
        Ok(written)
    }

    pub fn remove(&mut self, id: &str) -> Result<bool, String> {
        let Some(slot) = self.id_to_slot.remove(id) else {
            return Ok(false);
        };
        let slot_usize = slot as usize;
        if slot_usize < self.slot_to_id.len() {
            self.slot_to_id[slot_usize] = None;
        }
        self.live_count = self.id_to_slot.len();
        self.mmap = None;

        let mut vf = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.vec_path)
            .map_err(|e| format!("Open vec for remove: {e}"))?;
        let flag_off = (VEC_HEADER_LEN + slot_usize * self.slot_stride + 10) as u64;
        vf.seek(SeekFrom::Start(flag_off))
            .map_err(|e| format!("Seek tombstone: {e}"))?;
        vf.write_all(&FLAG_TOMBSTONE.to_le_bytes())
            .map_err(|e| format!("Write tombstone: {e}"))?;
        vf.seek(SeekFrom::Start(0))
            .map_err(|e| format!("Seek vec header: {e}"))?;
        vf.write_all(&self.encode_vec_header())
            .map_err(|e| format!("Write vec header: {e}"))?;
        vf.flush().map_err(|e| format!("Flush vec: {e}"))?;
        drop(vf);

        let mut idxf = OpenOptions::new()
            .append(true)
            .open(&self.idx_path)
            .map_err(|e| format!("Open idx for remove: {e}"))?;
        write_idx_entry(&mut idxf, IDX_OP_DELETE, slot, id)?;
        idxf.flush().map_err(|e| format!("Flush idx: {e}"))?;
        drop(idxf);

        self.remap()?;
        Ok(true)
    }

    /// Rewrite the backing files without tombstones, returning how many dead slots were reclaimed.
    pub fn compact(&mut self) -> Result<usize, String> {
        let dead = self.slot_count.saturating_sub(self.live_count);
        if dead == 0 {
            return Ok(0);
        }

        let tmp_vec = self.dir.join("embeddings.vec.tmp");
        let tmp_idx = self.dir.join("embeddings.idx.tmp");

        let mut new_id_to_slot = HashMap::with_capacity(self.live_count);
        let mut new_slot_to_id = Vec::with_capacity(self.live_count);

        {
            let mut vf = BufWriter::new(
                File::create(&tmp_vec).map_err(|e| format!("Create compact vec: {e}"))?,
            );
            let mut idxf = BufWriter::new(
                File::create(&tmp_idx).map_err(|e| format!("Create compact idx: {e}"))?,
            );

            // Placeholder header; rewritten with final counts below.
            vf.write_all(&self.encode_vec_header())
                .map_err(|e| format!("Write compact vec hdr: {e}"))?;
            idxf.write_all(&self.encode_idx_header())
                .map_err(|e| format!("Write compact idx hdr: {e}"))?;

            let map = self.mmap.as_ref().ok_or("No active mmap for compaction")?;
            let mut new_slot = 0u32;
            for (old_slot, maybe_id) in self.slot_to_id.iter().enumerate() {
                let Some(id) = maybe_id else {
                    continue;
                };
                let off = VEC_HEADER_LEN + old_slot * self.slot_stride;
                let record = &map[off..off + self.slot_stride];
                vf.write_all(record)
                    .map_err(|e| format!("Copy compact record: {e}"))?;
                write_idx_entry(&mut idxf, IDX_OP_PUT, new_slot, id)?;
                new_id_to_slot.insert(id.clone(), new_slot);
                new_slot_to_id.push(Some(id.clone()));
                new_slot += 1;
            }
            vf.flush().map_err(|e| format!("Flush compact vec: {e}"))?;
            idxf.flush().map_err(|e| format!("Flush compact idx: {e}"))?;
        }

        // Update header counts on tmp_vec before atomic swap.
        self.slot_count = new_slot_to_id.len();
        self.live_count = new_id_to_slot.len();
        self.id_to_slot = new_id_to_slot;
        self.slot_to_id = new_slot_to_id;
        {
            let mut vf = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&tmp_vec)
                .map_err(|e| format!("Reopen compact vec: {e}"))?;
            vf.seek(SeekFrom::Start(0))
                .map_err(|e| format!("Seek compact hdr: {e}"))?;
            vf.write_all(&self.encode_vec_header())
                .map_err(|e| format!("Write compact hdr: {e}"))?;
            vf.flush().map_err(|e| format!("Flush compact hdr: {e}"))?;
        }

        self.mmap = None;
        fs::rename(&tmp_vec, &self.vec_path)
            .map_err(|e| format!("Swap compact vec: {e}"))?;
        fs::rename(&tmp_idx, &self.idx_path)
            .map_err(|e| format!("Swap compact idx: {e}"))?;
        self.remap()?;
        Ok(dead)
    }

    #[inline]
    fn slot_raw(&self, slot: usize) -> Option<(f32, &[u8])> {
        let map = self.mmap.as_ref()?;
        let off = VEC_HEADER_LEN + slot * self.slot_stride;
        if off + self.slot_stride > map.len() {
            return None;
        }
        let flags = u16::from_le_bytes([map[off + 10], map[off + 11]]);
        if flags != FLAG_LIVE {
            return None;
        }
        let scale = f32::from_le_bytes(map[off + 12..off + 16].try_into().unwrap());
        let raw_vec = &map[off + SLOT_META_LEN..off + self.slot_stride];
        Some((scale, raw_vec))
    }

    /// Zero-copy quantized read: `(scale, raw_i8_slice)`.
    pub fn get_quantized(&self, id: &str) -> Option<(f32, &[i8])> {
        let &slot = self.id_to_slot.get(id)?;
        let (scale, raw) = self.slot_raw(slot as usize)?;
        // SAFETY: i8 and u8 have identical size and alignment (1).
        let i8_slice = unsafe { std::slice::from_raw_parts(raw.as_ptr() as *const i8, raw.len()) };
        Some((scale, i8_slice))
    }

    /// Dequantize a stored vector to `f32`, optionally truncating to an MRL prefix `mrl_dim`
    /// and re-normalizing the prefix.
    pub fn get_f32(&self, id: &str, mrl_dim: Option<usize>) -> Option<Vec<f32>> {
        let (scale, q) = self.get_quantized(id)?;
        let d_out = mrl_dim.unwrap_or(self.dim).min(self.dim);
        let mut out = vec![0.0f32; d_out];
        if d_out == self.dim {
            for d in 0..d_out {
                out[d] = (q[d] as f32) * scale;
            }
        } else {
            let mut norm_sq = 0.0f32;
            for d in 0..d_out {
                let v = (q[d] as f32) * scale;
                out[d] = v;
                norm_sq += v * v;
            }
            if norm_sq > 0.0 {
                let inv = 1.0 / norm_sq.sqrt();
                for v in &mut out {
                    *v *= inv;
                }
            }
        }
        Some(out)
    }

    /// Fast dot product between an `f32` weight vector (length `<= dim`) and a stored `int8` vector.
    /// Avoids allocating an intermediate `Vec<f32>`.
    pub fn dot_f32(&self, id: &str, weights: &[f32]) -> Option<f32> {
        let (scale, q) = self.get_quantized(id)?;
        let d_out = weights.len().min(self.dim);
        Some(dot_i8_f32(&q[..d_out], scale, &weights[..d_out], d_out < self.dim))
    }

    /// Score every live embedding in parallel against `(weights, bias)`.
    pub fn score_all(&self, weights: &[f32], bias: f32) -> Vec<(String, f32)> {
        let Some(map) = self.mmap.as_ref() else {
            return Vec::new();
        };
        let d_out = weights.len().min(self.dim);
        let renorm = d_out < self.dim;
        let stride = self.slot_stride;

        self.slot_to_id
            .par_iter()
            .enumerate()
            .filter_map(|(slot, maybe_id)| {
                let id = maybe_id.as_ref()?;
                let off = VEC_HEADER_LEN + slot * stride;
                if off + stride > map.len() {
                    return None;
                }
                let flags = u16::from_le_bytes([map[off + 10], map[off + 11]]);
                if flags != FLAG_LIVE {
                    return None;
                }
                let scale = f32::from_le_bytes(map[off + 12..off + 16].try_into().unwrap());
                let raw = &map[off + SLOT_META_LEN..off + SLOT_META_LEN + d_out];
                let q = unsafe { std::slice::from_raw_parts(raw.as_ptr() as *const i8, d_out) };
                let dot = dot_i8_f32(q, scale, &weights[..d_out], renorm);
                Some((id.clone(), dot + bias))
            })
            .collect()
    }

    /// Exact parallel `int8 × int8 -> i32` cosine similarity search over all stored vectors,
    /// supporting Matryoshka prefix truncation (`mrl_dim`).
    pub fn top_k_similar(
        &self,
        query: &[f32],
        k: usize,
        mrl_dim: Option<usize>,
    ) -> Vec<(String, f32)> {
        let Some(map) = self.mmap.as_ref() else {
            return Vec::new();
        };
        if k == 0 || query.is_empty() {
            return Vec::new();
        }
        let d_out = mrl_dim.unwrap_or(self.dim).min(self.dim).min(query.len());
        let renorm = d_out < self.dim;

        // Normalize query prefix before quantizing so integer dot product matches cosine.
        let mut q_normed = query[..d_out].to_vec();
        let q_n: f32 = q_normed.iter().map(|x| x * x).sum::<f32>().sqrt();
        if q_n > 0.0 {
            for v in &mut q_normed {
                *v /= q_n;
            }
        }
        let mut q_i8 = vec![0i8; d_out];
        let q_scale = quantize_symmetric_i8(&q_normed, &mut q_i8);
        if q_scale == 0.0 {
            return Vec::new();
        }

        let stride = self.slot_stride;
        let mut scored: Vec<(String, f32)> = self
            .slot_to_id
            .par_iter()
            .enumerate()
            .filter_map(|(slot, maybe_id)| {
                let id = maybe_id.as_ref()?;
                let off = VEC_HEADER_LEN + slot * stride;
                if off + stride > map.len() {
                    return None;
                }
                let flags = u16::from_le_bytes([map[off + 10], map[off + 11]]);
                if flags != FLAG_LIVE {
                    return None;
                }
                let d_scale = f32::from_le_bytes(map[off + 12..off + 16].try_into().unwrap());
                if d_scale == 0.0 {
                    return None;
                }
                let raw = &map[off + SLOT_META_LEN..off + SLOT_META_LEN + d_out];
                let mut acc = 0i32;
                let mut doc_sq = 0i32;
                for i in 0..d_out {
                    let dv = raw[i] as i8 as i32;
                    acc += (q_i8[i] as i32) * dv;
                    if renorm {
                        doc_sq += dv * dv;
                    }
                }
                let sim = if renorm {
                    if doc_sq == 0 {
                        0.0
                    } else {
                        (acc as f32) * q_scale / (doc_sq as f32).sqrt()
                    }
                } else {
                    (acc as f32) * q_scale * d_scale
                };
                Some((id.clone(), sim))
            })
            .collect();

        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        scored.truncate(k);
        scored
    }
}

#[inline]
pub fn quantize_symmetric_i8(v: &[f32], out: &mut [i8]) -> f32 {
    let mut amax = 0.0f32;
    for &x in v {
        let a = x.abs();
        if a > amax {
            amax = a;
        }
    }
    if amax == 0.0 {
        out.fill(0);
        return 0.0;
    }
    let scale = amax / 127.0;
    let inv_scale = 127.0 / amax;
    for (dst, &src) in out.iter_mut().zip(v.iter()) {
        *dst = (src * inv_scale).round().clamp(-127.0, 127.0) as i8;
    }
    scale
}

#[inline]
fn dot_i8_f32(q: &[i8], scale: f32, w: &[f32], renorm_prefix: bool) -> f32 {
    if scale == 0.0 {
        return 0.0;
    }
    let mut acc = 0.0f32;
    if renorm_prefix {
        let mut sq = 0i32;
        for i in 0..q.len() {
            let qi = q[i] as i32;
            acc += (qi as f32) * w[i];
            sq += qi * qi;
        }
        if sq == 0 {
            0.0
        } else {
            acc / (sq as f32).sqrt()
        }
    } else {
        for i in 0..q.len() {
            acc += (q[i] as f32) * w[i];
        }
        acc * scale
    }
}

fn write_idx_entry<W: Write>(w: &mut W, op: u8, slot: u32, id: &str) -> Result<(), String> {
    let id_bytes = id.as_bytes();
    let mut hdr = [0u8; 8];
    hdr[0] = op;
    hdr[1] = 0;
    hdr[2..4].copy_from_slice(&(id_bytes.len() as u16).to_le_bytes());
    hdr[4..8].copy_from_slice(&slot.to_le_bytes());
    w.write_all(&hdr)
        .map_err(|e| format!("Write idx entry hdr: {e}"))?;
    w.write_all(id_bytes)
        .map_err(|e| format!("Write idx entry id: {e}"))?;
    Ok(())
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ratarss-emb-{label}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn unit_vec(dim: usize, seed: u64) -> Vec<f32> {
        let mut s = seed.wrapping_add(1);
        let mut v = Vec::with_capacity(dim);
        let mut norm_sq = 0.0f32;
        for _ in 0..dim {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let f = (((s >> 33) as i32) as f32) / (i32::MAX as f32);
            v.push(f);
            norm_sq += f * f;
        }
        let inv = 1.0 / norm_sq.sqrt();
        for x in &mut v {
            *x *= inv;
        }
        v
    }

    #[test]
    fn roundtrip_upsert_remove_compact_and_reopen() {
        let dir = temp_dir("roundtrip");
        let dim = 1024;
        let v1 = unit_vec(dim, 1);
        let v2 = unit_vec(dim, 2);
        let v3 = unit_vec(dim, 3);

        {
            let mut db = Int8EmbeddingDb::open(&dir, dim, "test-model").unwrap();
            db.put_batch(&[("a1", &v1), ("a2", &v2)]).unwrap();
            assert_eq!(db.len(), 2);

            let got1 = db.get_f32("a1", None).unwrap();
            let cos: f32 = got1.iter().zip(&v1).map(|(a, b)| a * b).sum();
            assert!(cos > 0.9995, "int8 cosine fidelity too low: {cos}");

            // Upsert a1 with v3, remove a2, then compact.
            db.put_batch(&[("a1", &v3)]).unwrap();
            assert!(db.remove("a2").unwrap());
            assert_eq!(db.len(), 1);
            assert!(!db.contains("a2"));

            let reclaimed = db.compact().unwrap();
            assert_eq!(reclaimed, 1);
            assert_eq!(db.stats().total_slots, 1);
        }

        // Reopen from disk and verify persistence.
        let db = Int8EmbeddingDb::open(&dir, dim, "test-model").unwrap();
        assert_eq!(db.len(), 1);
        let got1 = db.get_f32("a1", None).unwrap();
        let cos: f32 = got1.iter().zip(&v3).map(|(a, b)| a * b).sum();
        assert!(cos > 0.9995, "reopened cosine fidelity too low: {cos}");

        // MRL prefix similarity search works at 256-d too.
        let top = db.top_k_similar(&v3, 1, Some(256));
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].0, "a1");
        assert!(top[0].1 > 0.99);

        let _ = fs::remove_dir_all(&dir);
    }
}
