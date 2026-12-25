use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{DdddOcrError, Result};

const CHARSET_OLD_JSON: &str = include_str!("../assets/charset_old.json");
const CHARSET_BETA_JSON: &str = include_str!("../assets/charset_beta.json");

const DIGITS: &str = "0123456789";
const LOWERCASE: &str = "abcdefghijklmnopqrstuvwxyz";
const UPPERCASE: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// Built-in official `ddddocr` OCR charset variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinCharset {
    /// Default model (`common_old.onnx`) charset (8,210 entries).
    Old,
    /// Beta model (`common.onnx`) charset (8,210 entries).
    Beta,
}

/// Character range restriction matching `ddddocr.DdddOcr.set_ranges(...)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CharsetRange {
    /// Official preset index:
    /// - `0`: digits `0-9`
    /// - `1`: lowercase `a-z`
    /// - `2`: uppercase `A-Z`
    /// - `3`: mixed ASCII letters `a-zA-Z`
    /// - `4`: lowercase + digits `a-z0-9`
    /// - `5`: uppercase + digits `A-Z0-9`
    /// - `6`: mixed ASCII letters + digits `a-zA-Z0-9` (recommended for bank captchas)
    /// - `7`: everything except ASCII letters & digits
    Preset(u8),
    /// Custom allowed characters string (each Unicode scalar is treated as one token).
    Custom(String),
    /// Explicit list of allowed tokens.
    List(Vec<String>),
}

impl CharsetRange {
    /// Parse a user/API range value: `"0"`..`"7"` maps to [`CharsetRange::Preset`],
    /// any other non-empty string maps to [`CharsetRange::Custom`].
    pub fn parse_str(raw: &str) -> Result<Self> {
        if raw.is_empty() {
            return Err(DdddOcrError::InvalidInput(
                "charset range string cannot be empty".into(),
            ));
        }
        if raw.len() == 1 {
            if let Ok(preset) = raw.parse::<u8>() {
                if preset <= 7 {
                    return Ok(Self::Preset(preset));
                }
            }
        }
        Ok(Self::Custom(raw.to_string()))
    }
}

/// Metadata JSON format used by custom `dddd_trainer` exported ONNX models (`charsets.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomCharsetConfig {
    pub charset: Vec<String>,
    #[serde(default)]
    pub word: bool,
    #[serde(default = "default_resize")]
    pub image: [i32; 2],
    #[serde(default = "default_channel")]
    pub channel: u32,
}

fn default_resize() -> [i32; 2] {
    [-1, 64]
}

fn default_channel() -> u32 {
    1
}

/// Manages the OCR output token table and optional character-range mask.
#[derive(Debug, Clone)]
pub struct CharsetManager {
    charset: Vec<String>,
    char_to_index: HashMap<String, usize>,
    range_tokens: Vec<String>,
    /// Filtered token indices into `charset`. When non-empty, position `0` is always
    /// the CTC blank token index (`0`, corresponding to `""`) so greedy CTC decoding
    /// stays aligned with `last_index = 0`.
    valid_indices: Vec<usize>,
}

impl CharsetManager {
    /// Load one of the built-in official `ddddocr` charsets.
    pub fn from_builtin(variant: BuiltinCharset) -> Result<Self> {
        let raw = match variant {
            BuiltinCharset::Old => CHARSET_OLD_JSON,
            BuiltinCharset::Beta => CHARSET_BETA_JSON,
        };
        let charset: Vec<String> = serde_json::from_str(raw)?;
        Ok(Self::from_vec(charset))
    }

    /// Construct from an explicit token list (index 0 should be CTC blank `""`).
    pub fn from_vec(charset: Vec<String>) -> Self {
        let mut char_to_index = HashMap::with_capacity(charset.len());
        for (idx, token) in charset.iter().enumerate() {
            char_to_index.entry(token.clone()).or_insert(idx);
        }
        Self {
            charset,
            char_to_index,
            range_tokens: Vec::new(),
            valid_indices: Vec::new(),
        }
    }

    /// Load a custom `charsets.json` exported alongside a custom ONNX model.
    pub fn from_custom_json_file<P: AsRef<Path>>(path: P) -> Result<(Self, CustomCharsetConfig)> {
        let path_ref = path.as_ref();
        let content = fs::read_to_string(path_ref).map_err(|e| {
            DdddOcrError::ModelLoad(format!(
                "failed to read charset file '{}': {e}",
                path_ref.display()
            ))
        })?;
        let config: CustomCharsetConfig = serde_json::from_str(&content)?;
        if config.charset.is_empty() {
            return Err(DdddOcrError::ModelLoad(
                "custom charset JSON contains an empty charset list".into(),
            ));
        }
        let manager = Self::from_vec(config.charset.clone());
        Ok((manager, config))
    }

    /// Restrict OCR decoding to a preset or custom character subset.
    pub fn set_ranges(&mut self, range: CharsetRange) -> Result<()> {
        let tokens: Vec<String> = match range {
            CharsetRange::Preset(code) => match code {
                0 => DIGITS.chars().map(|c| c.to_string()).collect(),
                1 => LOWERCASE.chars().map(|c| c.to_string()).collect(),
                2 => UPPERCASE.chars().map(|c| c.to_string()).collect(),
                3 => LOWERCASE
                    .chars()
                    .chain(UPPERCASE.chars())
                    .map(|c| c.to_string())
                    .collect(),
                4 => LOWERCASE
                    .chars()
                    .chain(DIGITS.chars())
                    .map(|c| c.to_string())
                    .collect(),
                5 => UPPERCASE
                    .chars()
                    .chain(DIGITS.chars())
                    .map(|c| c.to_string())
                    .collect(),
                6 => LOWERCASE
                    .chars()
                    .chain(UPPERCASE.chars())
                    .chain(DIGITS.chars())
                    .map(|c| c.to_string())
                    .collect(),
                7 => {
                    let excluded: BTreeSet<char> = LOWERCASE
                        .chars()
                        .chain(UPPERCASE.chars())
                        .chain(DIGITS.chars())
                        .collect();
                    self.charset
                        .iter()
                        .filter(|tok| {
                            if tok.is_empty() {
                                return false;
                            }
                            let mut chars = tok.chars();
                            match (chars.next(), chars.next()) {
                                (Some(c), None) => !excluded.contains(&c),
                                _ => true,
                            }
                        })
                        .cloned()
                        .collect()
                }
                other => {
                    return Err(DdddOcrError::InvalidInput(format!(
                        "unsupported charset preset {other}, expected 0..=7"
                    )));
                }
            },
            CharsetRange::Custom(text) => text.chars().map(|c| c.to_string()).collect(),
            CharsetRange::List(list) => list,
        };

        let mut unique_indices = BTreeSet::new();
        for tok in &tokens {
            if let Some(&idx) = self.char_to_index.get(tok) {
                if idx != 0 {
                    unique_indices.insert(idx);
                }
            }
        }

        if unique_indices.is_empty() {
            return Err(DdddOcrError::InvalidInput(
                "none of the requested characters exist in the active model charset".into(),
            ));
        }

        // Put CTC blank (index 0, "") first so filtered argmax index 0 always represents blank.
        let mut valid = Vec::with_capacity(unique_indices.len() + 1);
        valid.push(0);
        valid.extend(unique_indices);

        self.range_tokens = valid
            .iter()
            .map(|&idx| self.charset[idx].clone())
            .collect();
        self.valid_indices = valid;
        Ok(())
    }

    /// Clear any active character-range restriction and restore full charset decoding.
    pub fn clear_ranges(&mut self) {
        self.range_tokens.clear();
        self.valid_indices.clear();
    }

    /// Whether a subset range filter is currently active.
    pub fn has_range_filter(&self) -> bool {
        !self.valid_indices.is_empty()
    }

    /// Full model charset.
    pub fn charset(&self) -> &[String] {
        &self.charset
    }

    /// Active filtered token indices (empty when unfiltered).
    pub fn valid_indices(&self) -> &[usize] {
        &self.valid_indices
    }

    /// Active character strings corresponding to `valid_indices` (or full charset if unfiltered).
    pub fn active_chars(&self) -> &[String] {
        if self.valid_indices.is_empty() {
            &self.charset
        } else {
            &self.range_tokens
        }
    }

    /// Look up token string by full-charset index.
    pub fn index_to_char(&self, idx: usize) -> &str {
        self.charset.get(idx).map(String::as_str).unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_official_charsets_with_expected_size_and_blank() {
        let old = CharsetManager::from_builtin(BuiltinCharset::Old).unwrap();
        let beta = CharsetManager::from_builtin(BuiltinCharset::Beta).unwrap();
        assert_eq!(old.charset().len(), 8210);
        assert_eq!(beta.charset().len(), 8210);
        assert_eq!(old.index_to_char(0), "");
        assert_eq!(beta.index_to_char(0), "");
    }

    #[test]
    fn preset_ranges_include_blank_at_zero_and_exact_alnum_counts() {
        let mut mgr = CharsetManager::from_builtin(BuiltinCharset::Old).unwrap();

        mgr.set_ranges(CharsetRange::Preset(0)).unwrap();
        assert_eq!(mgr.valid_indices()[0], 0);
        assert_eq!(mgr.valid_indices().len(), 11); // "" + 0..9

        mgr.set_ranges(CharsetRange::Preset(6)).unwrap();
        assert_eq!(mgr.valid_indices()[0], 0);
        assert_eq!(mgr.valid_indices().len(), 63); // "" + 26 + 26 + 10

        mgr.set_ranges(CharsetRange::Preset(7)).unwrap();
        assert_eq!(mgr.valid_indices()[0], 0);
        assert_eq!(mgr.valid_indices().len(), 8210 - 62);

        mgr.clear_ranges();
        assert!(!mgr.has_range_filter());
    }

    #[test]
    fn custom_range_deduplicates_and_preserves_blank_first() {
        let mut mgr = CharsetManager::from_builtin(BuiltinCharset::Old).unwrap();
        mgr.set_ranges(CharsetRange::Custom("aa1231".into())).unwrap();
        assert_eq!(mgr.valid_indices()[0], 0);
        assert_eq!(mgr.valid_indices().len(), 5); // "" + a,1,2,3
    }
}
