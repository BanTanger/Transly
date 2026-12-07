//! Bounded reader for the GGUF v3 header (`docs/design/16-model-manager.md` §5).
//!
//! Manual import cannot trust a file's extension or its first four bytes. This
//! module reads the magic, version, metadata directory, tensor directory and
//! the declared data region, and proves that every tensor's byte span fits
//! inside the file. A file whose header parses but whose tensors point past EOF
//! is rejected here, not when llama.cpp loads it.
//!
//! Every count and length has a hard ceiling so a hostile header cannot make
//! the reader allocate or read unbounded amounts. Large arrays (the token
//! vocabulary) are validated element by element and skipped, never retained.
//!
//! The reader never interprets a chat template, a tokenizer vocabulary or
//! tensor payload values. It reports digests and counts; template policy lives
//! in `super::import`.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest as _, Sha256};
use thiserror::Error;

use transly_core::Digest;

use crate::catalog::{FileKind, Format, Manifest, Quant};

use super::error::ModelError;
use super::receipt::StructureVerifier;

pub const GGUF_MAGIC: [u8; 4] = *b"GGUF";
pub const GGUF_VERSION: u32 = 3;
/// llama.cpp's default `general.alignment`.
pub const DEFAULT_ALIGNMENT: u64 = 32;

/// Metadata key/value pairs in one file. Real models stay below 100.
pub const MAX_METADATA_ENTRIES: u64 = 16_384;
/// Tensor descriptors in one file. Qwen3-8B has 399.
pub const MAX_TENSORS: u64 = 262_144;
/// Metadata strings (keys, tokenizer model, chat template) in bytes.
pub const MAX_STRING_BYTES: u64 = 1 << 20;
/// Elements in one metadata array. Qwen's vocabulary is ~151k entries.
pub const MAX_ARRAY_ENTRIES: u64 = 4_194_304;
/// Total bytes a skipped/kept metadata value may occupy.
pub const MAX_METADATA_BYTES: u64 = 256 << 20;
/// Tensor rank. `GGML_MAX_DIMS` is 4.
pub const MAX_TENSOR_DIMS: u32 = 4;
/// Largest accepted declared context window.
pub const MAX_CONTEXT_TOKENS: u64 = 1 << 22;
/// Upper bound for `general.alignment`.
pub const MAX_ALIGNMENT: u64 = 1 << 16;

const MAX_TENSOR_NAME_BYTES: u64 = 1024;

#[derive(Debug, Error)]
pub enum GgufError {
    #[error("gguf read failed: {0}")]
    Io(#[from] io::Error),
    #[error("file does not start with the GGUF magic")]
    NotGguf,
    #[error("gguf version {0} is not supported")]
    UnsupportedVersion(u32),
    #[error("header ended after {at} bytes, {need} more bytes declared")]
    Truncated { at: u64, need: u64 },
    #[error("metadata entry count {0} exceeds the reader limit")]
    MetadataCount(u64),
    #[error("tensor count {0} exceeds the reader limit")]
    TensorCount(u64),
    #[error("metadata {key:?} declares {length} bytes, above the limit")]
    StringTooLong { key: String, length: u64 },
    #[error("metadata {key:?} array declares {length} elements, above the limit")]
    ArrayTooLong { key: String, length: u64 },
    #[error("metadata {0:?} was read more than once")]
    DuplicateKey(String),
    #[error("metadata {key:?} uses unknown value type {type_id}")]
    BadValueType { key: String, type_id: u32 },
    #[error("metadata {key:?} has the wrong type for its key")]
    WrongValueType { key: String },
    #[error("metadata section exceeds {0} bytes")]
    MetadataSize(u64),
    #[error("tensor {name:?} rank {rank} is outside 1..={MAX_TENSOR_DIMS}")]
    BadTensorRank { name: String, rank: u32 },
    #[error("tensor {name:?} has a zero dimension or a dimension that overflows")]
    BadTensorDims { name: String },
    #[error("tensor {name:?} uses unknown ggml type {type_id}")]
    UnsupportedTensorType { name: String, type_id: u32 },
    #[error("tensor {name:?} offset {offset} is not aligned to {alignment}")]
    TensorMisaligned {
        name: String,
        offset: u64,
        alignment: u64,
    },
    #[error("tensor {name:?} starts at {offset} after the previous tensor ended at {previous}")]
    TensorOrder {
        name: String,
        offset: u64,
        previous: u64,
    },
    #[error("tensor data ends at {end} but the file is {file_size} bytes")]
    TensorOutOfBounds { end: u64, file_size: u64 },
    #[error("general.alignment {0} is not a power of two between 8 and {MAX_ALIGNMENT}")]
    BadAlignment(u64),
    #[error("tensor sizes overflow the file length")]
    SizeOverflow,
    #[error("split metadata is incomplete or inconsistent")]
    BadSplit,
}

impl GgufError {
    /// The API error code this failure maps to (design §11).
    pub fn code(&self) -> &'static str {
        match self {
            GgufError::UnsupportedVersion(_)
            | GgufError::NotGguf
            | GgufError::Truncated { .. }
            | GgufError::MetadataCount(_)
            | GgufError::TensorCount(_)
            | GgufError::StringTooLong { .. }
            | GgufError::ArrayTooLong { .. }
            | GgufError::DuplicateKey(_)
            | GgufError::BadValueType { .. }
            | GgufError::WrongValueType { .. }
            | GgufError::MetadataSize(_)
            | GgufError::BadTensorRank { .. }
            | GgufError::BadTensorDims { .. }
            | GgufError::UnsupportedTensorType { .. }
            | GgufError::TensorMisaligned { .. }
            | GgufError::TensorOrder { .. }
            | GgufError::TensorOutOfBounds { .. }
            | GgufError::BadAlignment(_)
            | GgufError::SizeOverflow
            | GgufError::BadSplit => "UNSUPPORTED_MODEL",
            GgufError::Io(_) => "SOURCE_UNAVAILABLE",
        }
    }
}

/// Shard placement declared inside a GGUF file (`split.no` / `split.count`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitPlacement {
    /// 1-based shard number.
    pub index: u32,
    /// Total shards in the set.
    pub count: u32,
}

/// Everything import policy needs from a header. No payload is retained.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GgufInfo {
    pub version: u32,
    pub architecture: String,
    pub name: Option<String>,
    /// `general.file_type` as published by the converter.
    pub file_type: Option<u32>,
    pub quant: Option<Quant>,
    pub context_length: Option<u32>,
    pub tokenizer_model: Option<String>,
    /// Entries in `tokenizer.ggml.tokens`, when present.
    pub token_count: Option<u64>,
    /// SHA-256 of the embedded `tokenizer.chat_template`, when present.
    pub chat_template_sha256: Option<Digest>,
    pub chat_template_bytes: Option<u64>,
    pub split: Option<SplitPlacement>,
    pub tensor_count: u64,
    /// Sum of the tensors' byte sizes, computed from rank, dimensions and type.
    pub tensor_bytes: u64,
    /// Byte offset where the tensor data section starts.
    pub data_offset: u64,
    pub file_size: u64,
}

/// Parse the header of a GGUF file of `file_size` bytes.
///
/// `reader` is consumed up to the end of the tensor directory. Tensor payload
/// is never read: its declared spans are checked against `file_size`.
pub fn inspect_reader(reader: impl Read, file_size: u64) -> Result<GgufInfo, GgufError> {
    let mut cursor = Cursor::new(reader, file_size);
    let mut magic = [0u8; 4];
    cursor.exact(&mut magic)?;
    if magic != GGUF_MAGIC {
        return Err(GgufError::NotGguf);
    }
    let version = cursor.u32()?;
    if version != GGUF_VERSION {
        return Err(GgufError::UnsupportedVersion(version));
    }
    // GGUF v3 header order is version, tensor_count, metadata_kv_count.
    let tensor_count = cursor.u64()?;
    if tensor_count > MAX_TENSORS {
        return Err(GgufError::TensorCount(tensor_count));
    }
    let metadata_count = cursor.u64()?;
    if metadata_count > MAX_METADATA_ENTRIES {
        return Err(GgufError::MetadataCount(metadata_count));
    }

    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut architecture = None;
    let mut name = None;
    let mut file_type = None;
    let mut alignment = None;
    let mut tokenizer_model = None;
    let mut token_count = None;
    let mut chat_template_sha256 = None;
    let mut chat_template_bytes = None;
    let mut split_no = None;
    let mut split_count = None;
    let mut context_lengths: Vec<(String, u64)> = Vec::new();

    for _ in 0..metadata_count {
        let key = cursor.string(MAX_STRING_BYTES)?;
        if !seen_keys.insert(key.clone()) {
            return Err(GgufError::DuplicateKey(key));
        }
        let type_id = cursor.u32()?;
        match key.as_str() {
            "general.architecture" => {
                architecture = Some(cursor.metadata_string(&key, type_id)?);
            }
            "general.name" => {
                name = Some(cursor.metadata_string(&key, type_id)?);
            }
            "general.file_type" => {
                file_type = Some(cursor.metadata_u32(&key, type_id)?);
            }
            "general.alignment" => {
                alignment = Some(cursor.metadata_u32(&key, type_id)? as u64);
            }
            "tokenizer.ggml.model" => {
                tokenizer_model = Some(cursor.metadata_string(&key, type_id)?);
            }
            "tokenizer.ggml.tokens" => {
                token_count = Some(cursor.metadata_array_count(&key, type_id)?);
            }
            "tokenizer.chat_template" => {
                let template = cursor.metadata_string_bytes(&key, type_id)?;
                chat_template_bytes = Some(template.len() as u64);
                chat_template_sha256 = Some(sha256(&template));
            }
            "split.no" => {
                split_no = Some(cursor.metadata_u32(&key, type_id)?);
            }
            "split.count" => {
                split_count = Some(cursor.metadata_u32(&key, type_id)?);
            }
            _ => {
                if key.ends_with(".context_length") {
                    context_lengths.push((key.clone(), cursor.metadata_uint(&key, type_id)?));
                } else {
                    cursor.skip_value(type_id)?;
                }
            }
        }
    }

    let architecture = architecture.unwrap_or_default();
    if architecture.is_empty() {
        return Err(GgufError::WrongValueType {
            key: "general.architecture".to_owned(),
        });
    }
    let context_length = context_lengths
        .iter()
        .find(|(key, _)| key == &format!("{architecture}.context_length"))
        .map(|(_, value)| *value);
    if context_length.is_some_and(|value| value == 0 || value > MAX_CONTEXT_TOKENS) {
        return Err(GgufError::WrongValueType {
            key: format!("{architecture}.context_length"),
        });
    }

    let alignment = match alignment {
        Some(alignment)
            if alignment >= 8
                && alignment <= MAX_ALIGNMENT
                && alignment.is_power_of_two() =>
        {
            alignment
        }
        Some(alignment) => return Err(GgufError::BadAlignment(alignment)),
        None => DEFAULT_ALIGNMENT,
    };

    let split = match (split_no, split_count) {
        (None, None) => None,
        (Some(index), Some(count)) => {
            if index == 0 || count == 0 || index > count {
                return Err(GgufError::BadSplit);
            }
            Some(SplitPlacement { index, count })
        }
        _ => return Err(GgufError::BadSplit),
    };

    let mut names = HashSet::with_capacity(tensor_count.min(4096) as usize);
    let mut tensor_bytes = 0u64;
    let mut previous_end = 0u64;
    for position in 0..tensor_count {
        let tensor_name = cursor.string(MAX_TENSOR_NAME_BYTES)?;
        if !names.insert(name_hash(&tensor_name)) {
            return Err(GgufError::TensorOrder {
                name: tensor_name,
                offset: 0,
                previous: 0,
            });
        }
        let rank = cursor.u32()?;
        if rank == 0 || rank > MAX_TENSOR_DIMS {
            return Err(GgufError::BadTensorRank {
                name: tensor_name,
                rank,
            });
        }
        let mut elements = 1u64;
        for _ in 0..rank {
            let dimension = cursor.u64()?;
            if dimension == 0 {
                return Err(GgufError::BadTensorDims {
                    name: tensor_name,
                });
            }
            elements = elements
                .checked_mul(dimension)
                .ok_or(GgufError::SizeOverflow)?;
        }
        let type_id = cursor.u32()?;
        let byte_size = element_byte_size(type_id, elements).ok_or_else(|| {
            GgufError::UnsupportedTensorType {
                name: tensor_name.clone(),
                type_id,
            }
        })?;
        let offset = cursor.u64()?;
        if offset % alignment != 0 {
            return Err(GgufError::TensorMisaligned {
                name: tensor_name,
                offset,
                alignment,
            });
        }
        if position > 0 && offset < previous_end {
            return Err(GgufError::TensorOrder {
                name: tensor_name,
                offset,
                previous: previous_end,
            });
        }
        tensor_bytes = tensor_bytes
            .checked_add(byte_size)
            .ok_or(GgufError::SizeOverflow)?;
        previous_end = offset.checked_add(byte_size).ok_or(GgufError::SizeOverflow)?;
    }

    // GGUF pads the tensor directory to `general.alignment`; tensor offsets are
    // relative to that aligned start. The padding bytes are not metadata.
    let raw_offset = cursor.position();
    let data_offset = raw_offset
        .checked_add(alignment - 1)
        .ok_or(GgufError::SizeOverflow)?
        / alignment
        * alignment;
    if data_offset > file_size {
        return Err(GgufError::Truncated {
            at: raw_offset,
            need: data_offset - raw_offset,
        });
    }
    // Tensor offsets are relative to the data section; the last tensor's end is
    // the only bound that matters once offsets are monotonic and aligned.
    let data_end = data_offset
        .checked_add(previous_end)
        .ok_or(GgufError::SizeOverflow)?;
    if data_end > file_size {
        return Err(GgufError::TensorOutOfBounds {
            end: data_end,
            file_size,
        });
    }

    Ok(GgufInfo {
        version,
        architecture,
        name,
        file_type,
        quant: file_type.and_then(quant_of_file_type),
        context_length: context_length.map(|value| value as u32),
        tokenizer_model,
        token_count,
        chat_template_sha256,
        chat_template_bytes,
        split,
        tensor_count,
        tensor_bytes,
        data_offset,
        file_size,
    })
}

/// `general.file_type` values that map onto a quant this build supports.
///
/// Numbers are llama.cpp's `llama_ftype`; every other value (including the
/// removed legacy ids) yields `None`, and import refuses it.
pub fn quant_of_file_type(file_type: u32) -> Option<Quant> {
    match file_type {
        0 => Some(Quant::Fp32),
        1 => Some(Quant::Fp16),
        7 => Some(Quant::Q80),
        8 => Some(Quant::Q50),
        14 => Some(Quant::Q4KS),
        15 => Some(Quant::Q4KM),
        30 => Some(Quant::Iq4Xs),
        _ => None,
    }
}

/// GGML tensor type traits: `(elements per block, bytes per block)`.
///
/// The table is the one llama.cpp 2d9b1f0 uses; an id not listed here is
/// unknown to this build and must not be guessed.
fn type_traits(type_id: u32) -> Option<(u64, u64)> {
    let traits = match type_id {
        0 => (1, 4),      // F32
        1 => (1, 2),      // F16
        2 => (32, 18),    // Q4_0
        3 => (32, 20),    // Q4_1
        6 => (32, 22),    // Q5_0
        7 => (32, 24),    // Q5_1
        8 => (32, 34),    // Q8_0
        9 => (32, 36),    // Q8_1
        10 => (256, 84),  // Q2_K
        11 => (256, 110), // Q3_K
        12 => (256, 144), // Q4_K
        13 => (256, 176), // Q5_K
        14 => (256, 210), // Q6_K
        15 => (256, 292), // Q8_K
        16 => (256, 66),  // IQ2_XXS
        17 => (256, 74),  // IQ2_XS
        18 => (256, 98),  // IQ3_XXS
        19 => (256, 50),  // IQ1_S
        20 => (32, 18),   // IQ4_NL
        21 => (256, 110), // IQ3_S
        22 => (256, 82),  // IQ2_S
        23 => (256, 136), // IQ4_XS
        24 => (1, 1),     // I8
        25 => (1, 2),     // I16
        26 => (1, 4),     // I32
        27 => (1, 8),     // I64
        28 => (1, 8),     // F64
        29 => (256, 56),  // IQ1_M
        30 => (1, 2),     // BF16
        34 => (256, 54),  // TQ1_0
        35 => (256, 66),  // TQ2_0
        _ => return None,
    };
    Some(traits)
}

/// Bytes a tensor of `elements` values occupies, checking block divisibility.
fn element_byte_size(type_id: u32, elements: u64) -> Option<u64> {
    if elements == 0 {
        return None;
    }
    let (block_elements, block_bytes) = type_traits(type_id)?;
    if elements % block_elements != 0 {
        return None;
    }
    (elements / block_elements).checked_mul(block_bytes)
}

/// Map shard filenames such as `name-00002-of-00003.gguf` to their placement.
pub fn split_of_file_name(name: &str) -> Option<SplitPlacement> {
    let stem = name.strip_suffix(".gguf")?;
    let (prefix, count) = stem.rsplit_once("-of-")?;
    let (prefix, index) = prefix.rsplit_once('-')?;
    if prefix.is_empty() || index.len() != 5 || count.len() != 5 {
        return None;
    }
    if !index.bytes().all(|byte| byte.is_ascii_digit())
        || !count.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let index: u32 = index.parse().ok()?;
    let count: u32 = count.parse().ok()?;
    (index >= 1 && count >= 1 && index <= count).then_some(SplitPlacement { index, count })
}

fn sha256(bytes: &[u8]) -> Digest {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Digest::of_hex(&hex).expect("sha256 is 64 lowercase hex characters")
}

/// Order-independent 64-bit hash used to detect duplicate tensor names without
/// retaining every name. Collisions only cost a false duplicate rejection.
fn name_hash(name: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    hash
}

struct Cursor<R> {
    inner: R,
    position: u64,
    file_size: u64,
    metadata_bytes: u64,
}

impl<R: Read> Cursor<R> {
    fn new(inner: R, file_size: u64) -> Self {
        Self {
            inner,
            position: 0,
            file_size,
            metadata_bytes: 0,
        }
    }

    fn position(&self) -> u64 {
        self.position
    }

    fn exact(&mut self, buffer: &mut [u8]) -> Result<(), GgufError> {
        let need = buffer.len() as u64;
        let end = self.position.checked_add(need).ok_or(GgufError::SizeOverflow)?;
        if end > self.file_size {
            return Err(GgufError::Truncated {
                at: self.position,
                need,
            });
        }
        self.inner.read_exact(buffer)?;
        self.position = end;
        Ok(())
    }

    fn u8(&mut self) -> Result<u8, GgufError> {
        let mut buffer = [0u8; 1];
        self.exact(&mut buffer)?;
        Ok(buffer[0])
    }

    fn u32(&mut self) -> Result<u32, GgufError> {
        let mut buffer = [0u8; 4];
        self.exact(&mut buffer)?;
        Ok(u32::from_le_bytes(buffer))
    }

    fn u64(&mut self) -> Result<u64, GgufError> {
        let mut buffer = [0u8; 8];
        self.exact(&mut buffer)?;
        Ok(u64::from_le_bytes(buffer))
    }

    /// Read a length-prefixed UTF-8 string, bounded by `limit` bytes.
    fn string(&mut self, limit: u64) -> Result<String, GgufError> {
        let length = self.u64()?;
        if length > limit {
            return Err(GgufError::StringTooLong {
                key: String::new(),
                length,
            });
        }
        self.bounded_metadata(length)?;
        let length_usize = usize::try_from(length).map_err(|_| GgufError::StringTooLong {
            key: String::new(),
            length,
        })?;
        let mut bytes = vec![0u8; length_usize];
        self.exact(&mut bytes)?;
        String::from_utf8(bytes).map_err(|_| GgufError::StringTooLong {
            key: String::new(),
            length,
        })
    }

    fn bounded_metadata(&mut self, length: u64) -> Result<(), GgufError> {
        self.metadata_bytes = self
            .metadata_bytes
            .checked_add(length)
            .ok_or(GgufError::SizeOverflow)?;
        if self.metadata_bytes > MAX_METADATA_BYTES {
            return Err(GgufError::MetadataSize(MAX_METADATA_BYTES));
        }
        Ok(())
    }

    fn metadata_string_bytes(&mut self, key: &str, type_id: u32) -> Result<Vec<u8>, GgufError> {
        if type_id != 8 {
            return Err(GgufError::WrongValueType {
                key: key.to_owned(),
            });
        }
        let length = self.u64()?;
        if length > MAX_STRING_BYTES {
            return Err(GgufError::StringTooLong {
                key: key.to_owned(),
                length,
            });
        }
        self.bounded_metadata(length)?;
        let length_usize = usize::try_from(length).map_err(|_| GgufError::StringTooLong {
            key: key.to_owned(),
            length,
        })?;
        let mut bytes = vec![0u8; length_usize];
        self.exact(&mut bytes)?;
        Ok(bytes)
    }

    fn metadata_string(&mut self, key: &str, type_id: u32) -> Result<String, GgufError> {
        let bytes = self.metadata_string_bytes(key, type_id)?;
        String::from_utf8(bytes).map_err(|_| GgufError::WrongValueType {
            key: key.to_owned(),
        })
    }

    fn metadata_u32(&mut self, key: &str, type_id: u32) -> Result<u32, GgufError> {
        if type_id != 4 {
            return Err(GgufError::WrongValueType {
                key: key.to_owned(),
            });
        }
        self.u32()
    }

    fn metadata_uint(&mut self, key: &str, type_id: u32) -> Result<u64, GgufError> {
        match type_id {
            0 => Ok(u64::from(self.u8()?)),
            2 => {
                let mut buffer = [0u8; 2];
                self.exact(&mut buffer)?;
                Ok(u64::from(u16::from_le_bytes(buffer)))
            }
            4 => Ok(u64::from(self.u32()?)),
            10 => self.u64(),
            _ => Err(GgufError::WrongValueType {
                key: key.to_owned(),
            }),
        }
    }

    fn metadata_array_count(&mut self, key: &str, type_id: u32) -> Result<u64, GgufError> {
        if type_id != 9 {
            return Err(GgufError::WrongValueType {
                key: key.to_owned(),
            });
        }
        let element_type = self.u32()?;
        let count = self.u64()?;
        if count > MAX_ARRAY_ENTRIES {
            return Err(GgufError::ArrayTooLong {
                key: key.to_owned(),
                length: count,
            });
        }
        for _ in 0..count {
            self.skip_value(element_type)?;
        }
        Ok(count)
    }

    fn skip_value(&mut self, type_id: u32) -> Result<(), GgufError> {
        match type_id {
            0 | 1 | 7 => {
                self.u8()?;
            }
            2 | 3 => {
                self.skip_exact(2)?;
            }
            4 | 5 | 6 => {
                self.skip_exact(4)?;
            }
            10 | 11 | 12 => {
                self.skip_exact(8)?;
            }
            8 => {
                let length = self.u64()?;
                if length > MAX_STRING_BYTES {
                    return Err(GgufError::StringTooLong {
                        key: String::new(),
                        length,
                    });
                }
                self.bounded_metadata(length)?;
                self.skip_exact(length)?;
            }
            9 => {
                let element_type = self.u32()?;
                let count = self.u64()?;
                if count > MAX_ARRAY_ENTRIES {
                    return Err(GgufError::ArrayTooLong {
                        key: String::new(),
                        length: count,
                    });
                }
                for _ in 0..count {
                    self.skip_value(element_type)?;
                }
            }
            other => {
                return Err(GgufError::BadValueType {
                    key: String::new(),
                    type_id: other,
                });
            }
        }
        Ok(())
    }

    fn skip_exact(&mut self, length: u64) -> Result<(), GgufError> {
        let end = self
            .position
            .checked_add(length)
            .ok_or(GgufError::SizeOverflow)?;
        if end > self.file_size {
            return Err(GgufError::Truncated {
                at: self.position,
                need: length,
            });
        }
        let mut remaining = length;
        let mut buffer = [0u8; 8192];
        while remaining > 0 {
            let chunk = remaining.min(buffer.len() as u64) as usize;
            self.inner.read_exact(&mut buffer[..chunk])?;
            remaining -= chunk as u64;
        }
        self.position = end;
        Ok(())
    }
}

/// Install-time structure check for a staged model (`StructureVerifier`).
///
/// GGUF: every weights member is re-parsed and must still agree with the
/// manifest on architecture, quantization and shard placement. The manager
/// already re-hashed the bytes; this proves the header also matches, so a file
/// whose digest was recorded correctly but whose declared architecture differs
/// never reaches `installed/`.
///
/// Non-GGUF offline packages: the exact member set, sizes and digests are the
/// install-time check. Loading the model to prove it runs is the activation
/// path's job and must not happen during installation.
#[derive(Clone, Copy, Debug, Default)]
pub struct GgufStructureVerifier;

impl StructureVerifier for GgufStructureVerifier {
    fn verify(&self, manifest: &Manifest, files_root: &Path) -> Result<(), ModelError> {
        if manifest.format != Format::Gguf {
            return Ok(());
        }
        let weights: Vec<&crate::catalog::FileMember> = manifest
            .files
            .iter()
            .filter(|member| member.kind == FileKind::Weights)
            .collect();
        if weights.is_empty() {
            return Err(ModelError::UnsupportedModel(format!(
                "{} has no weights member",
                manifest.id
            )));
        }
        for member in weights {
            let path = super::receipt::safe_join(files_root, &member.path)?;
            let file = fs::File::open(&path).map_err(|source| ModelError::io(&path, source))?;
            let file_size = fs::metadata(&path)
                .map_err(|source| ModelError::io(&path, source))?
                .len();
            let info = inspect_reader(file, file_size)
                .map_err(|error| ModelError::from_import_code(error.code(), error.to_string()))?;
            if info.architecture != manifest.architecture || info.quant != Some(manifest.quant) {
                return Err(ModelError::UnsupportedModel(format!(
                    "{} declares {} {:?}, manifest requires {} {:?}",
                    member.path, info.architecture, info.quant, manifest.architecture, manifest.quant
                )));
            }
            if info.tensor_count == 0 {
                return Err(ModelError::UnsupportedModel(format!(
                    "{} has no tensors",
                    member.path
                )));
            }
            let expected = if member.shard_count > 1 {
                Some(SplitPlacement {
                    index: member.shard_index,
                    count: member.shard_count,
                })
            } else {
                None
            };
            if info.split != expected {
                return Err(ModelError::UnsupportedModel(format!(
                    "{} split metadata does not match the manifest",
                    member.path
                )));
            }
            if manifest.chat_template.mode == crate::catalog::TemplateMode::EmbeddedVerified
                && info.chat_template_sha256.as_ref() != manifest.chat_template.sha256.as_ref()
            {
                return Err(ModelError::UnsupportedModel(format!(
                    "{} embedded template is not the verified one",
                    member.path
                )));
            }
        }
        Ok(())
    }
}
