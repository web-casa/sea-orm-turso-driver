//! Turso native `F32_BLOB(N)` vector helpers for Sea-ORM 2.0.
//!
//! # Important Turso behavior
//! - `F32_BLOB(N)` stores little-endian IEEE-754 `f32` values (`4 * N` bytes).
//! - Turso's `vector_distance_cos(col, ?)` and `vector_distance_l2(col, ?)` accept BOTH direct
//!   binary blob binding ([`VectorF32::into_sea_value`], preferred for zero precision loss and
//!   speed) and `vector32('[...]')` text literals ([`VectorF32::to_turso_literal`]).
//! - Calling `vector_distance_cos(NULL, ?)` raises a Turso `ConversionError` rather than
//!   returning `NULL`. Always filter nullable vector columns with `WHERE <col> IS NOT NULL`.

use sea_orm::sea_query::{ColumnType, Value as SeaValue};
use thiserror::Error;

/// Errors raised when constructing, normalizing, decoding, or referencing `F32_BLOB` vectors.
#[derive(Debug, Error, PartialEq)]
pub enum VectorError {
    #[error("Vector must not be empty")]
    Empty,

    #[error("Vector dimension mismatch: expected {expected}, got {actual}")]
    DimensionMismatch { expected: usize, actual: usize },

    #[error("Vector contains non-finite value ({value}) at index {index}")]
    NonFinite { index: usize, value: f32 },

    #[error("Cannot L2-normalize a zero-magnitude vector")]
    ZeroNorm,

    #[error("Invalid F32_BLOB byte length {len}: must be a non-empty multiple of 4 (or 4*N + 1 with 0x01 tag)")]
    InvalidBlobLength { len: usize },

    #[error("Invalid SQL column/table identifier '{identifier}'")]
    InvalidIdentifier { identifier: String },

    #[error("Hybrid weight alpha ({alpha}) must be finite and within 0.0..=1.0")]
    InvalidAlpha { alpha: f64 },

    #[error("Score '{field}' ({value}) must be finite")]
    NonFiniteScore { field: &'static str, value: f64 },
}

/// Validated, finite `f32` embedding vector ready for Turso `F32_BLOB(N)` storage and similarity queries.
#[derive(Debug, Clone, PartialEq)]
pub struct VectorF32 {
    values: Vec<f32>,
}

impl VectorF32 {
    /// Construct a validated vector, rejecting empty inputs and `NaN` / `Infinity` elements.
    pub fn new(values: Vec<f32>) -> Result<Self, VectorError> {
        if values.is_empty() {
            return Err(VectorError::Empty);
        }
        for (index, &value) in values.iter().enumerate() {
            if !value.is_finite() {
                return Err(VectorError::NonFinite { index, value });
            }
        }
        Ok(Self { values })
    }

    /// Construct a validated vector enforcing an exact dimension `expected_dim`.
    pub fn with_dim(values: Vec<f32>, expected_dim: usize) -> Result<Self, VectorError> {
        let vec = Self::new(values)?;
        if vec.values.len() != expected_dim {
            return Err(VectorError::DimensionMismatch {
                expected: expected_dim,
                actual: vec.values.len(),
            });
        }
        Ok(vec)
    }

    /// Vector dimensionality.
    pub fn dim(&self) -> usize {
        self.values.len()
    }

    /// Borrow the underlying `f32` slice.
    pub fn as_slice(&self) -> &[f32] {
        &self.values
    }

    /// Consume the wrapper and return the raw `Vec<f32>`.
    pub fn into_vec(self) -> Vec<f32> {
        self.values
    }

    /// Compute the Euclidean (L2) norm in `f64` precision.
    pub fn l2_norm(&self) -> f64 {
        self.values
            .iter()
            .map(|&v| f64::from(v) * f64::from(v))
            .sum::<f64>()
            .sqrt()
    }

    /// Return a unit-length L2-normalized copy of this vector.
    pub fn into_normalized(mut self) -> Result<Self, VectorError> {
        let norm = self.l2_norm();
        if !norm.is_finite() || norm == 0.0 {
            return Err(VectorError::ZeroNorm);
        }
        for v in &mut self.values {
            let scaled = (f64::from(*v) / norm) as f32;
            if !scaled.is_finite() {
                return Err(VectorError::ZeroNorm);
            }
            *v = scaled;
        }
        Ok(self)
    }

    /// Encode as raw little-endian IEEE-754 `f32` bytes (`4 * dim` bytes), which Turso's
    /// `F32_BLOB(N)` columns and `vector_distance_cos(col, ?)` accept directly via `Blob` binding.
    pub fn to_f32_blob(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(self.values.len() * 4);
        for &v in &self.values {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        buf
    }

    /// Decode a Turso `F32_BLOB(N)` byte buffer back into [`VectorF32`].
    ///
    /// Supports both Turso's raw `4 * N` little-endian encoding and LibSQL's `4 * N + 1` encoding
    /// (with trailing `0x01` float32 type tag).
    pub fn from_f32_blob(bytes: &[u8]) -> Result<Self, VectorError> {
        let payload = if bytes.len() >= 5 && bytes.len() % 4 == 1 && bytes.last() == Some(&0x01) {
            &bytes[..bytes.len() - 1]
        } else if !bytes.is_empty() && bytes.len().is_multiple_of(4) {
            bytes
        } else {
            return Err(VectorError::InvalidBlobLength { len: bytes.len() });
        };

        let mut values = Vec::with_capacity(payload.len() / 4);
        for chunk in payload.chunks_exact(4) {
            let arr = [chunk[0], chunk[1], chunk[2], chunk[3]];
            values.push(f32::from_le_bytes(arr));
        }
        Self::new(values)
    }

    /// Convert directly into a `sea_query::Value::Bytes` parameter for zero-overhead binary binding.
    pub fn into_sea_value(self) -> SeaValue {
        SeaValue::Bytes(Some(self.to_f32_blob()))
    }

    /// Format as a safe JSON-array string literal (`"[0.1,0.2,...]"`) suitable for `vector32(?1)`.
    pub fn to_turso_literal(&self) -> String {
        let mut s = String::with_capacity(self.values.len() * 10 + 2);
        s.push('[');
        for (i, &v) in self.values.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            // All elements are pre-validated finite f32 values.
            s.push_str(&v.to_string());
        }
        s.push(']');
        s
    }
}

/// Build a SeaQuery [`ColumnType`] for `F32_BLOB(dim)` usable in `sea-orm-migration` `Table::create()`.
pub fn f32_blob_column_type(dim: usize) -> Result<ColumnType, VectorError> {
    if dim == 0 {
        return Err(VectorError::Empty);
    }
    Ok(ColumnType::custom(format!("F32_BLOB({dim})")))
}

/// Validate a SQL column reference (`column` or `table.column`) strictly against `[A-Za-z_][A-Za-z0-9_]*`.
pub fn validate_sql_identifier(ident: &str) -> Result<&str, VectorError> {
    let trimmed = ident.trim();
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.is_empty() || parts.len() > 2 {
        return Err(VectorError::InvalidIdentifier {
            identifier: ident.to_string(),
        });
    }
    for part in parts {
        if part.is_empty()
            || part.len() > 128
            || part.as_bytes()[0].is_ascii_digit()
            || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(VectorError::InvalidIdentifier {
                identifier: ident.to_string(),
            });
        }
    }
    Ok(trimmed)
}

fn quote_validated_identifier(ident: &str) -> Result<String, VectorError> {
    let valid = validate_sql_identifier(ident)?;
    let quoted = valid
        .split('.')
        .map(|part| format!("\"{part}\""))
        .collect::<Vec<_>>()
        .join(".");
    Ok(quoted)
}

/// Render a validated `vector_distance_cos("<col>", ?<param_index>)` SQL expression.
///
/// Bind the parameter with [`VectorF32::into_sea_value`] (binary blob) and ensure nullable
/// columns include `<col> IS NOT NULL` in the `WHERE` clause.
pub fn vector_distance_cos_sql(col: &str, param_index: usize) -> Result<String, VectorError> {
    let col = quote_validated_identifier(col)?;
    if param_index == 0 {
        return Err(VectorError::InvalidIdentifier {
            identifier: "param_index must be >= 1".to_string(),
        });
    }
    Ok(format!("vector_distance_cos({col}, ?{param_index})"))
}

/// Render a validated `vector_distance_l2("<col>", ?<param_index>)` SQL expression.
pub fn vector_distance_l2_sql(col: &str, param_index: usize) -> Result<String, VectorError> {
    let col = quote_validated_identifier(col)?;
    if param_index == 0 {
        return Err(VectorError::InvalidIdentifier {
            identifier: "param_index must be >= 1".to_string(),
        });
    }
    Ok(format!("vector_distance_l2({col}, ?{param_index})"))
}

/// Convert Turso's cosine distance (`0.0` = identical, `2.0` = opposite) into cosine similarity
/// clamped to `[-1.0, 1.0]`.
pub fn cosine_distance_to_similarity(distance: f64) -> f64 {
    if !distance.is_finite() {
        return -1.0;
    }
    (1.0 - distance).clamp(-1.0, 1.0)
}

/// Blend vector similarity and keyword score using weight `alpha` in `[0.0, 1.0]`:
/// `alpha * vector_similarity + (1.0 - alpha) * keyword_score`.
pub fn hybrid_score(
    vector_similarity: f64,
    keyword_score: f64,
    alpha: f64,
) -> Result<f64, VectorError> {
    if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
        return Err(VectorError::InvalidAlpha { alpha });
    }
    if !vector_similarity.is_finite() {
        return Err(VectorError::NonFiniteScore {
            field: "vector_similarity",
            value: vector_similarity,
        });
    }
    if !keyword_score.is_finite() {
        return Err(VectorError::NonFiniteScore {
            field: "keyword_score",
            value: keyword_score,
        });
    }
    Ok(alpha * vector_similarity + (1.0 - alpha) * keyword_score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_normalizes_and_roundtrips_f32_blob() {
        assert_eq!(VectorF32::new(vec![]), Err(VectorError::Empty));
        assert!(matches!(
            VectorF32::new(vec![1.0, f32::NAN]),
            Err(VectorError::NonFinite { index: 1, .. })
        ));
        assert!(matches!(
            VectorF32::new(vec![f32::INFINITY]),
            Err(VectorError::NonFinite { index: 0, .. })
        ));
        assert!(matches!(
            VectorF32::with_dim(vec![1.0, 2.0], 3),
            Err(VectorError::DimensionMismatch {
                expected: 3,
                actual: 2
            })
        ));
        assert_eq!(
            VectorF32::new(vec![0.0, 0.0])
                .expect("zeros")
                .into_normalized(),
            Err(VectorError::ZeroNorm)
        );

        let tiny = VectorF32::new(vec![1e-20_f32, 0.0])
            .expect("tiny non-zero")
            .into_normalized()
            .expect("tiny vector must normalize");
        assert!((tiny.as_slice()[0] - 1.0).abs() < 1e-6);

        let v = VectorF32::with_dim(vec![3.0, 4.0], 2)
            .expect("valid")
            .into_normalized()
            .expect("norm");
        assert!((v.l2_norm() - 1.0).abs() < 1e-6);

        let blob = v.to_f32_blob();
        assert_eq!(blob.len(), 8);
        let decoded = VectorF32::from_f32_blob(&blob).expect("decode raw");
        assert_eq!(decoded, v);

        // Also decode LibSQL 4*N + 1 format with trailing 0x01 tag.
        let mut tagged = blob;
        tagged.push(0x01);
        assert_eq!(VectorF32::from_f32_blob(&tagged).expect("decode tagged"), v);
    }

    #[test]
    fn identifier_guard_and_sql_helpers_reject_injection() {
        assert_eq!(
            vector_distance_cos_sql("docs.embedding", 1).expect("valid"),
            "vector_distance_cos(\"docs\".\"embedding\", ?1)"
        );
        assert_eq!(
            vector_distance_l2_sql("order", 2).expect("reserved keyword quoted"),
            "vector_distance_l2(\"order\", ?2)"
        );
        assert!(vector_distance_cos_sql("embedding); DROP TABLE docs; --", 1).is_err());
        assert!(vector_distance_cos_sql("embedding", 0).is_err());
        assert!((cosine_distance_to_similarity(0.2) - 0.8).abs() < 1e-9);
        assert!((hybrid_score(0.8, 0.5, 0.7).expect("blend") - 0.71).abs() < 1e-9);
        assert!(hybrid_score(0.8, 0.5, 1.5).is_err());
        assert!(hybrid_score(f64::NAN, 0.5, 0.0).is_err());
        assert!(hybrid_score(0.5, f64::INFINITY, 1.0).is_err());
    }
}
