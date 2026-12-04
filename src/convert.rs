//! Bidirectional value conversion between `sea_orm::sea_query::Value` and `turso::Value`,
//! covering every SQLite DDL column type emitted by `sea-query 1.0`.

use std::collections::BTreeMap;

use sea_orm::sea_query::Value as SeaValue;
use sea_orm::{DbErr, ProxyRow};
use turso::{Column, Value as TursoValue};

use crate::options::{ColumnValueKind, IntegerMapping, TimestampTzMapping, TypeMappingConfig};

/// Convert a Sea-ORM / SeaQuery bound parameter into a `turso::Value`.
pub(crate) fn sea_value_to_turso(val: &SeaValue) -> Result<TursoValue, DbErr> {
    let out = match val {
        SeaValue::Bool(v) => match v {
            Some(b) => TursoValue::Integer(if *b { 1 } else { 0 }),
            None => TursoValue::Null,
        },
        SeaValue::TinyInt(v) => v.map_or(TursoValue::Null, |n| TursoValue::Integer(i64::from(n))),
        SeaValue::SmallInt(v) => v.map_or(TursoValue::Null, |n| TursoValue::Integer(i64::from(n))),
        SeaValue::Int(v) => v.map_or(TursoValue::Null, |n| TursoValue::Integer(i64::from(n))),
        SeaValue::BigInt(v) => v.map_or(TursoValue::Null, TursoValue::Integer),
        SeaValue::TinyUnsigned(v) => {
            v.map_or(TursoValue::Null, |n| TursoValue::Integer(i64::from(n)))
        }
        SeaValue::SmallUnsigned(v) => {
            v.map_or(TursoValue::Null, |n| TursoValue::Integer(i64::from(n)))
        }
        SeaValue::Unsigned(v) => v.map_or(TursoValue::Null, |n| TursoValue::Integer(i64::from(n))),
        SeaValue::BigUnsigned(v) => match v {
            Some(n) => {
                let signed = i64::try_from(*n).map_err(|_| {
                    DbErr::Type(format!(
                        "u64 value {n} exceeds SQLite/Turso signed i64::MAX ({})",
                        i64::MAX
                    ))
                })?;
                TursoValue::Integer(signed)
            }
            None => TursoValue::Null,
        },
        SeaValue::Float(v) => v.map_or(TursoValue::Null, |n| TursoValue::Real(f64::from(n))),
        SeaValue::Double(v) => v.map_or(TursoValue::Null, TursoValue::Real),
        SeaValue::String(v) => match v {
            Some(s) => TursoValue::Text(s.clone()),
            None => TursoValue::Null,
        },
        SeaValue::Char(v) => match v {
            Some(c) => TursoValue::Text(c.to_string()),
            None => TursoValue::Null,
        },
        SeaValue::Bytes(v) => match v {
            Some(b) => TursoValue::Blob(b.clone()),
            None => TursoValue::Null,
        },
        #[cfg(feature = "with-json")]
        SeaValue::Json(v) => match v {
            Some(j) => {
                let text = serde_json::to_string(j.as_ref()).map_err(|e| {
                    DbErr::Type(format!("Failed to serialize JSON parameter for Turso: {e}"))
                })?;
                TursoValue::Text(text)
            }
            None => TursoValue::Null,
        },
        #[cfg(feature = "with-chrono")]
        SeaValue::ChronoDate(v) => match v {
            Some(d) => TursoValue::Text(d.format("%Y-%m-%d").to_string()),
            None => TursoValue::Null,
        },
        #[cfg(feature = "with-chrono")]
        SeaValue::ChronoTime(v) => match v {
            Some(t) => TursoValue::Text(t.format("%H:%M:%S%.f").to_string()),
            None => TursoValue::Null,
        },
        #[cfg(feature = "with-chrono")]
        SeaValue::ChronoDateTime(v) => match v {
            Some(dt) => TursoValue::Text(dt.format("%Y-%m-%d %H:%M:%S%.f").to_string()),
            None => TursoValue::Null,
        },
        #[cfg(feature = "with-chrono")]
        SeaValue::ChronoDateTimeUtc(v) => match v {
            Some(dt) => TursoValue::Text(dt.to_rfc3339()),
            None => TursoValue::Null,
        },
        #[cfg(feature = "with-chrono")]
        SeaValue::ChronoDateTimeLocal(v) => match v {
            Some(dt) => TursoValue::Text(dt.to_rfc3339()),
            None => TursoValue::Null,
        },
        #[cfg(feature = "with-chrono")]
        SeaValue::ChronoDateTimeWithTimeZone(v) => match v {
            Some(dt) => TursoValue::Text(dt.to_rfc3339()),
            None => TursoValue::Null,
        },
        #[cfg(feature = "with-time")]
        SeaValue::TimeDate(v) => match v {
            Some(d) => TursoValue::Text(d.to_string()),
            None => TursoValue::Null,
        },
        #[cfg(feature = "with-time")]
        SeaValue::TimeTime(v) => match v {
            Some(t) => TursoValue::Text(t.to_string()),
            None => TursoValue::Null,
        },
        #[cfg(feature = "with-time")]
        SeaValue::TimeDateTime(v) => match v {
            Some(dt) => TursoValue::Text(format!("{} {}", dt.date(), dt.time())),
            None => TursoValue::Null,
        },
        #[cfg(feature = "with-time")]
        SeaValue::TimeDateTimeWithTimeZone(v) => match v {
            Some(dt) => {
                let s = dt
                    .format(&time::format_description::well_known::Rfc3339)
                    .map_err(|e| DbErr::Type(format!("Failed to format OffsetDateTime: {e}")))?;
                TursoValue::Text(s)
            }
            None => TursoValue::Null,
        },
        #[cfg(feature = "with-uuid")]
        SeaValue::Uuid(v) => match v {
            Some(u) => TursoValue::Text(u.hyphenated().to_string()),
            None => TursoValue::Null,
        },
        #[cfg(feature = "with-rust_decimal")]
        SeaValue::Decimal(v) => match v {
            Some(d) => TursoValue::Text(d.to_string()),
            None => TursoValue::Null,
        },
        SeaValue::Enum(v) => match v {
            sea_orm::sea_query::value::OptionEnum::Some(e) => TursoValue::Text(e.value.to_string()),
            sea_orm::sea_query::value::OptionEnum::None(_) => TursoValue::Null,
        },
        #[allow(unreachable_patterns)]
        other => {
            return Err(DbErr::Type(format!(
                "Unsupported SeaQuery parameter value variant for Turso: {other:?}"
            )));
        }
    };
    Ok(out)
}

/// Statement-level lexical hints passed during row decoding.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RowDecodeContext {
    pub(crate) is_seaql_migrations: bool,
    pub(crate) is_schema_probe: bool,
}

/// Convert a single Turso row into a Sea-ORM [`ProxyRow`] using statement column metadata
/// (`decl_type`) and explicit [`TypeMappingConfig`] disambiguation hints.
pub(crate) fn turso_row_to_proxy_row(
    columns: &[Column],
    row: &turso::Row,
    cfg: &TypeMappingConfig,
    ctx: RowDecodeContext,
) -> Result<ProxyRow, DbErr> {
    let mut values = BTreeMap::new();
    for (idx, col) in columns.iter().enumerate() {
        let col_name = col.name();
        let turso_val = row.get_value(idx).map_err(|e| {
            DbErr::Query(sea_orm::RuntimeErr::Internal(format!(
                "Failed to read column '{col_name}' at index {idx}: {e}"
            )))
        })?;
        let sea_val = turso_value_to_sea_with_ctx(turso_val, col.decl_type(), col_name, cfg, ctx)?;
        values.insert(col_name.to_string(), sea_val);
    }
    Ok(ProxyRow::new(values))
}

/// Convert one Turso cell into a typed `sea_query::Value`.
#[cfg(test)]
pub(crate) fn turso_value_to_sea(
    val: TursoValue,
    decl_type: Option<&str>,
    col_name: &str,
    cfg: &TypeMappingConfig,
    is_seaql_migrations: bool,
) -> Result<SeaValue, DbErr> {
    turso_value_to_sea_with_ctx(
        val,
        decl_type,
        col_name,
        cfg,
        RowDecodeContext {
            is_seaql_migrations,
            is_schema_probe: false,
        },
    )
}

/// Convert one Turso cell into a typed `sea_query::Value` with statement-level lexical context.
pub(crate) fn turso_value_to_sea_with_ctx(
    val: TursoValue,
    decl_type: Option<&str>,
    col_name: &str,
    cfg: &TypeMappingConfig,
    ctx: RowDecodeContext,
) -> Result<SeaValue, DbErr> {
    let lower_col = col_name.to_ascii_lowercase();

    // 1. User-configured per-column hint takes highest precedence.
    if let Some(&hint) = cfg.column_hints.get(&lower_col) {
        return decode_by_kind(val, hint, col_name);
    }

    // 2. Built-in rule so `sea-orm-migration`'s `seaql_migrations.applied_at: i64` works
    //    out-of-the-box even though SQLite DDL declares it as `integer`. Only applies when
    //    `decl_type` is missing or an integer-family type so a JOIN with an unrelated TEXT/REAL
    //    `applied_at` column is never mis-decoded.
    let is_integer_or_empty_decl = decl_type.is_none_or(|d| {
        let base = d.trim().split('(').next().unwrap_or("").trim();
        base.is_empty()
            || base.eq_ignore_ascii_case("integer")
            || base.eq_ignore_ascii_case("int")
            || base.eq_ignore_ascii_case("int4")
            || base.eq_ignore_ascii_case("bigint")
            || base.eq_ignore_ascii_case("int8")
            || base.eq_ignore_ascii_case("mediumint")
    });
    if cfg.builtin_seaql_migrations_hint
        && ctx.is_seaql_migrations
        && lower_col == "applied_at"
        && is_integer_or_empty_decl
        && matches!(val, TursoValue::Integer(_) | TursoValue::Null)
    {
        return decode_by_kind(val, ColumnValueKind::BigInt, col_name);
    }

    // 2b. Built-in rule so `sea-orm-migration` / `sea-schema` SQLite probe queries
    //     (`SELECT COUNT(*) > 0 AS "has_table" | "has_column" | "has_index" FROM ...`)
    //     decode 0/1 integer cells as `Value::Bool` instead of typeless `Value::BigInt`.
    //     Strictly restricted to integer `0`/`1` values so `NULL`, non-boolean integers,
    //     or text values fall through unchanged.
    if ctx.is_schema_probe
        && decl_type.is_none_or(|d| d.trim().is_empty())
        && matches!(lower_col.as_str(), "has_table" | "has_column" | "has_index")
    {
        if let TursoValue::Integer(n @ (0 | 1)) = val {
            return Ok(SeaValue::Bool(Some(n == 1)));
        }
    }

    // 3. Declared column type from Turso `Statement::columns()`.
    if let Some(raw_decl) = decl_type {
        let trimmed = raw_decl.trim();
        if !trimmed.is_empty() {
            if let Some(kind) = infer_kind_from_decl_type(trimmed, cfg) {
                return decode_by_kind(val, kind, col_name);
            }
        }
    }

    // 4. Typeless expression columns (e.g. `COUNT(*)`, `vector_distance_cos(...)`, literals):
    //    Integer -> BigInt (matches Sea-ORM Paginator's `try_get::<i64>("num_items")`).
    Ok(match val {
        TursoValue::Null => SeaValue::String(None),
        TursoValue::Integer(n) => SeaValue::BigInt(Some(n)),
        TursoValue::Real(f) => SeaValue::Double(Some(f)),
        TursoValue::Text(s) => SeaValue::String(Some(s)),
        TursoValue::Blob(b) => SeaValue::Bytes(Some(b)),
    })
}

/// Map `sea-query 1.0` SQLite DDL type names (and standard SQLite type declarations) to
/// a concrete [`ColumnValueKind`].
pub(crate) fn infer_kind_from_decl_type(
    raw_decl: &str,
    cfg: &TypeMappingConfig,
) -> Option<ColumnValueKind> {
    let upper = raw_decl.trim().to_ascii_uppercase();
    let (base, params) = match upper.find('(') {
        Some(idx) => (upper[..idx].trim(), Some(&upper[idx..])),
        None => (upper.as_str(), None),
    };

    match base {
        "BOOL" | "BOOLEAN" => Some(ColumnValueKind::Bool),
        "TINYINT" | "INT1" => Some(ColumnValueKind::TinyInt),
        "SMALLINT" | "INT2" => Some(ColumnValueKind::SmallInt),
        "BIGINT" | "INT8" => Some(ColumnValueKind::BigInt),
        "TINYUNSIGNED" | "UINT1" | "TINYINT UNSIGNED" => Some(ColumnValueKind::TinyUnsigned),
        "SMALLUNSIGNED" | "UINT2" | "SMALLINT UNSIGNED" => Some(ColumnValueKind::SmallUnsigned),
        "UNSIGNED" | "UINT" | "UINT4" | "INT UNSIGNED" | "INTEGER UNSIGNED" => {
            Some(ColumnValueKind::Unsigned)
        }
        "BIGUNSIGNED" | "UINT8" | "BIGINT UNSIGNED" => Some(ColumnValueKind::BigUnsigned),
        "INT" | "INTEGER" | "INT4" | "MEDIUMINT" => Some(match cfg.integer_mapping {
            IntegerMapping::I32 => ColumnValueKind::Int,
            IntegerMapping::I64 => ColumnValueKind::BigInt,
        }),
        "FLOAT" | "REAL4" | "FLOAT4" => Some(ColumnValueKind::Float),
        "DOUBLE" | "DOUBLE PRECISION" | "FLOAT8" => Some(ColumnValueKind::Double),
        // sea-query emits `real(p, s)` for Decimal(Some((p, s))) and `real_decimal` / `real_money`
        // for Decimal(None) / Money; bare `REAL` is f64.
        "REAL" => {
            #[cfg(feature = "with-rust_decimal")]
            if params.is_some_and(|p| p.contains(',')) {
                return Some(ColumnValueKind::Decimal);
            }
            let _ = params;
            Some(ColumnValueKind::Double)
        }
        "REAL_DECIMAL" | "REAL_MONEY" | "DECIMAL" | "NUMERIC" => {
            #[cfg(feature = "with-rust_decimal")]
            {
                Some(ColumnValueKind::Decimal)
            }
            #[cfg(not(feature = "with-rust_decimal"))]
            {
                Some(ColumnValueKind::Double)
            }
        }
        "JSON" | "JSONB" | "JSON_TEXT" | "JSONB_TEXT" => {
            #[cfg(feature = "with-json")]
            {
                Some(ColumnValueKind::Json)
            }
            #[cfg(not(feature = "with-json"))]
            {
                Some(ColumnValueKind::String)
            }
        }
        "UUID" | "UUID_TEXT" => {
            #[cfg(feature = "with-uuid")]
            {
                Some(ColumnValueKind::Uuid)
            }
            #[cfg(not(feature = "with-uuid"))]
            {
                Some(ColumnValueKind::String)
            }
        }
        "TIMESTAMP_WITH_TIMEZONE_TEXT" | "TIMESTAMP_WITH_TIME_ZONE" | "TIMESTAMPTZ" => {
            Some(timestamp_tz_kind(cfg.timestamp_tz_mapping))
        }
        "DATETIME" | "DATETIME_TEXT" | "TIMESTAMP" | "TIMESTAMP_TEXT" => {
            #[cfg(feature = "with-chrono")]
            {
                Some(ColumnValueKind::ChronoDateTime)
            }
            #[cfg(all(not(feature = "with-chrono"), feature = "with-time"))]
            {
                Some(ColumnValueKind::TimeDateTime)
            }
            #[cfg(all(not(feature = "with-chrono"), not(feature = "with-time")))]
            {
                Some(ColumnValueKind::String)
            }
        }
        "DATE" | "DATE_TEXT" => {
            #[cfg(feature = "with-chrono")]
            {
                Some(ColumnValueKind::ChronoDate)
            }
            #[cfg(all(not(feature = "with-chrono"), feature = "with-time"))]
            {
                Some(ColumnValueKind::TimeDate)
            }
            #[cfg(all(not(feature = "with-chrono"), not(feature = "with-time")))]
            {
                Some(ColumnValueKind::String)
            }
        }
        "TIME" | "TIME_TEXT" => {
            #[cfg(feature = "with-chrono")]
            {
                Some(ColumnValueKind::ChronoTime)
            }
            #[cfg(all(not(feature = "with-chrono"), feature = "with-time"))]
            {
                Some(ColumnValueKind::TimeTime)
            }
            #[cfg(all(not(feature = "with-chrono"), not(feature = "with-time")))]
            {
                Some(ColumnValueKind::String)
            }
        }
        "BLOB" | "VARBINARY_BLOB" | "BINARY" | "VARBINARY" | "BYTEA" | "F32_BLOB" | "F64_BLOB" => {
            Some(ColumnValueKind::Bytes)
        }
        "TEXT" | "VARCHAR" | "CHARACTER VARYING" | "VARYING CHARACTER" | "CHAR" | "CHARACTER"
        | "CLOB" | "NVARCHAR" | "NCHAR" | "ENUM_TEXT" => Some(ColumnValueKind::String),
        _ => None,
    }
}

fn timestamp_tz_kind(mapping: TimestampTzMapping) -> ColumnValueKind {
    match mapping {
        #[cfg(feature = "with-chrono")]
        TimestampTzMapping::ChronoUtc => ColumnValueKind::ChronoDateTimeUtc,
        #[cfg(feature = "with-chrono")]
        TimestampTzMapping::ChronoFixedOffset => ColumnValueKind::ChronoDateTimeWithTimeZone,
        #[cfg(feature = "with-chrono")]
        TimestampTzMapping::ChronoLocal => ColumnValueKind::ChronoDateTimeLocal,
        #[cfg(feature = "with-time")]
        TimestampTzMapping::TimeOffsetDateTime => ColumnValueKind::TimeDateTimeWithTimeZone,
        TimestampTzMapping::String => ColumnValueKind::String,
    }
}

fn require_exact_i64(val: &TursoValue, col: &str) -> Result<i64, DbErr> {
    match val {
        TursoValue::Integer(n) => Ok(*n),
        TursoValue::Real(f) => {
            if f.is_finite()
                && f.fract() == 0.0
                && *f >= (i64::MIN as f64)
                && *f < (i64::MAX as f64)
            {
                Ok(*f as i64)
            } else {
                Err(DbErr::Type(format!(
                    "Column '{col}': refusing to silently truncate non-integral REAL {f} to integer"
                )))
            }
        }
        TursoValue::Text(s) => s.trim().parse::<i64>().map_err(|e| {
            DbErr::Type(format!(
                "Column '{col}': cannot parse text '{s}' as integer: {e}"
            ))
        }),
        other => Err(DbErr::Type(format!(
            "Column '{col}': expected integer value, got {other:?}"
        ))),
    }
}

fn require_f64(val: &TursoValue, col: &str) -> Result<f64, DbErr> {
    match val {
        TursoValue::Real(f) => Ok(*f),
        // SQLite/Turso numeric affinity may store exact integer values (e.g. `0`) in REAL columns.
        TursoValue::Integer(n) => Ok(*n as f64),
        TursoValue::Text(s) => s.trim().parse::<f64>().map_err(|e| {
            DbErr::Type(format!(
                "Column '{col}': cannot parse text '{s}' as float: {e}"
            ))
        }),
        other => Err(DbErr::Type(format!(
            "Column '{col}': expected numeric value, got {other:?}"
        ))),
    }
}

fn require_text(val: TursoValue, col: &str) -> Result<String, DbErr> {
    match val {
        TursoValue::Text(s) => Ok(s),
        TursoValue::Integer(n) => Ok(n.to_string()),
        TursoValue::Real(f) => Ok(f.to_string()),
        TursoValue::Blob(b) => String::from_utf8(b)
            .map_err(|e| DbErr::Type(format!("Column '{col}': blob is not valid UTF-8 text: {e}"))),
        TursoValue::Null => Err(DbErr::Type(format!("Column '{col}': unexpected NULL"))),
    }
}

fn decode_by_kind(val: TursoValue, kind: ColumnValueKind, col: &str) -> Result<SeaValue, DbErr> {
    if matches!(val, TursoValue::Null) {
        return Ok(typed_null(kind));
    }

    match kind {
        ColumnValueKind::Bool => {
            let b = match &val {
                TursoValue::Integer(n) => *n != 0,
                TursoValue::Text(s) => match s.trim().to_ascii_lowercase().as_str() {
                    "1" | "true" | "t" | "yes" => true,
                    "0" | "false" | "f" | "no" => false,
                    _ => {
                        return Err(DbErr::Type(format!(
                            "Column '{col}': invalid boolean text '{s}'"
                        )));
                    }
                },
                _ => require_exact_i64(&val, col)? != 0,
            };
            Ok(SeaValue::Bool(Some(b)))
        }
        ColumnValueKind::TinyInt => {
            let n = require_exact_i64(&val, col)?;
            let v = i8::try_from(n)
                .map_err(|_| DbErr::Type(format!("Column '{col}': integer {n} out of i8 range")))?;
            Ok(SeaValue::TinyInt(Some(v)))
        }
        ColumnValueKind::SmallInt => {
            let n = require_exact_i64(&val, col)?;
            let v = i16::try_from(n).map_err(|_| {
                DbErr::Type(format!("Column '{col}': integer {n} out of i16 range"))
            })?;
            Ok(SeaValue::SmallInt(Some(v)))
        }
        ColumnValueKind::Int => {
            let n = require_exact_i64(&val, col)?;
            if let Ok(v) = i32::try_from(n) {
                Ok(SeaValue::Int(Some(v)))
            } else {
                // Widen automatically when an INTEGER column holds a 64-bit value.
                Ok(SeaValue::BigInt(Some(n)))
            }
        }
        ColumnValueKind::BigInt => Ok(SeaValue::BigInt(Some(require_exact_i64(&val, col)?))),
        ColumnValueKind::TinyUnsigned => {
            let n = require_exact_i64(&val, col)?;
            let v = u8::try_from(n)
                .map_err(|_| DbErr::Type(format!("Column '{col}': integer {n} out of u8 range")))?;
            Ok(SeaValue::TinyUnsigned(Some(v)))
        }
        ColumnValueKind::SmallUnsigned => {
            let n = require_exact_i64(&val, col)?;
            let v = u16::try_from(n).map_err(|_| {
                DbErr::Type(format!("Column '{col}': integer {n} out of u16 range"))
            })?;
            Ok(SeaValue::SmallUnsigned(Some(v)))
        }
        ColumnValueKind::Unsigned => {
            let n = require_exact_i64(&val, col)?;
            let v = u32::try_from(n).map_err(|_| {
                DbErr::Type(format!("Column '{col}': integer {n} out of u32 range"))
            })?;
            Ok(SeaValue::Unsigned(Some(v)))
        }
        ColumnValueKind::BigUnsigned => {
            let n = require_exact_i64(&val, col)?;
            let v = u64::try_from(n).map_err(|_| {
                DbErr::Type(format!("Column '{col}': negative integer {n} for u64"))
            })?;
            Ok(SeaValue::BigUnsigned(Some(v)))
        }
        ColumnValueKind::Float => Ok(SeaValue::Float(Some(require_f64(&val, col)? as f32))),
        ColumnValueKind::Double => Ok(SeaValue::Double(Some(require_f64(&val, col)?))),
        ColumnValueKind::Char => {
            let text = require_text(val, col)?;
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(SeaValue::Char(Some(c))),
                _ => Err(DbErr::Type(format!(
                    "Column '{col}': expected single character for Char, got '{text}'"
                ))),
            }
        }
        ColumnValueKind::String => Ok(SeaValue::String(Some(require_text(val, col)?))),
        ColumnValueKind::Bytes => match val {
            TursoValue::Blob(b) => Ok(SeaValue::Bytes(Some(b))),
            TursoValue::Text(s) => Ok(SeaValue::Bytes(Some(s.into_bytes()))),
            other => Err(DbErr::Type(format!(
                "Column '{col}': expected BLOB, got {other:?}"
            ))),
        },
        #[cfg(feature = "with-json")]
        ColumnValueKind::Json => {
            let text = require_text(val, col)?;
            let parsed: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| DbErr::Type(format!("Column '{col}': invalid JSON text: {e}")))?;
            Ok(SeaValue::Json(Some(Box::new(parsed))))
        }
        #[cfg(feature = "with-uuid")]
        ColumnValueKind::Uuid => {
            let parsed = match val {
                TursoValue::Text(s) => uuid::Uuid::parse_str(s.trim()).map_err(|e| {
                    DbErr::Type(format!("Column '{col}': invalid UUID text '{s}': {e}"))
                })?,
                TursoValue::Blob(b) => uuid::Uuid::from_slice(&b).map_err(|e| {
                    DbErr::Type(format!("Column '{col}': invalid 16-byte UUID blob: {e}"))
                })?,
                #[allow(unreachable_patterns)]
                other => {
                    return Err(DbErr::Type(format!(
                        "Column '{col}': expected UUID text/blob, got {other:?}"
                    )));
                }
            };
            Ok(SeaValue::Uuid(Some(parsed)))
        }
        #[cfg(feature = "with-rust_decimal")]
        ColumnValueKind::Decimal => {
            let parsed = match val {
                TursoValue::Integer(n) => rust_decimal::Decimal::from(n),
                TursoValue::Real(f) => rust_decimal::Decimal::try_from(f).map_err(|e| {
                    DbErr::Type(format!(
                        "Column '{col}': cannot convert REAL {f} to Decimal: {e}"
                    ))
                })?,
                TursoValue::Text(text) => {
                    let s = text.trim();
                    s.parse::<rust_decimal::Decimal>()
                        .or_else(|_| rust_decimal::Decimal::from_scientific(s))
                        .map_err(|e| {
                            DbErr::Type(format!(
                                "Column '{col}': invalid Decimal value '{text}': {e}"
                            ))
                        })?
                }
                #[allow(unreachable_patterns)]
                other => {
                    return Err(DbErr::Type(format!(
                        "Column '{col}': expected Decimal text/number, got {other:?}"
                    )));
                }
            };
            Ok(SeaValue::Decimal(Some(parsed)))
        }
        #[cfg(feature = "with-chrono")]
        ColumnValueKind::ChronoDate => {
            let text = require_text(val, col)?;
            let d = chrono::NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d")
                .map_err(|e| DbErr::Type(format!("Column '{col}': invalid date '{text}': {e}")))?;
            Ok(SeaValue::ChronoDate(Some(d)))
        }
        #[cfg(feature = "with-chrono")]
        ColumnValueKind::ChronoTime => {
            let text = require_text(val, col)?;
            let t = chrono::NaiveTime::parse_from_str(text.trim(), "%H:%M:%S%.f")
                .or_else(|_| chrono::NaiveTime::parse_from_str(text.trim(), "%H:%M:%S"))
                .map_err(|e| DbErr::Type(format!("Column '{col}': invalid time '{text}': {e}")))?;
            Ok(SeaValue::ChronoTime(Some(t)))
        }
        #[cfg(feature = "with-chrono")]
        ColumnValueKind::ChronoDateTime => {
            let text = require_text(val, col)?;
            let dt = parse_chrono_naive_datetime(text.trim()).map_err(|e| {
                DbErr::Type(format!("Column '{col}': invalid datetime '{text}': {e}"))
            })?;
            Ok(SeaValue::ChronoDateTime(Some(dt)))
        }
        #[cfg(feature = "with-chrono")]
        ColumnValueKind::ChronoDateTimeUtc => {
            let text = require_text(val, col)?;
            let dt = parse_chrono_fixed(text.trim())
                .map(|fixed| fixed.with_timezone(&chrono::Utc))
                .or_else(|_| {
                    parse_chrono_naive_datetime(text.trim()).map(|naive| {
                        chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(
                            naive,
                            chrono::Utc,
                        )
                    })
                })
                .map_err(|e| {
                    DbErr::Type(format!(
                        "Column '{col}': invalid UTC timestamp '{text}': {e}"
                    ))
                })?;
            Ok(SeaValue::ChronoDateTimeUtc(Some(dt)))
        }
        #[cfg(feature = "with-chrono")]
        ColumnValueKind::ChronoDateTimeLocal => {
            let text = require_text(val, col)?;
            let dt = parse_chrono_fixed(text.trim())
                .map(|fixed| fixed.with_timezone(&chrono::Local))
                .or_else(|_| {
                    parse_chrono_naive_datetime(text.trim()).map(|naive| {
                        chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(
                            naive,
                            chrono::Utc,
                        )
                        .with_timezone(&chrono::Local)
                    })
                })
                .map_err(|e| {
                    DbErr::Type(format!(
                        "Column '{col}': invalid Local timestamp '{text}': {e}"
                    ))
                })?;
            Ok(SeaValue::ChronoDateTimeLocal(Some(dt)))
        }
        #[cfg(feature = "with-chrono")]
        ColumnValueKind::ChronoDateTimeWithTimeZone => {
            let text = require_text(val, col)?;
            let dt = parse_chrono_fixed(text.trim())
                .or_else(|_| {
                    parse_chrono_naive_datetime(text.trim()).map(|naive| {
                        chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(
                            naive,
                            chrono::Utc,
                        )
                        .fixed_offset()
                    })
                })
                .map_err(|e| {
                    DbErr::Type(format!(
                        "Column '{col}': invalid FixedOffset timestamp '{text}': {e}"
                    ))
                })?;
            Ok(SeaValue::ChronoDateTimeWithTimeZone(Some(dt)))
        }
        #[cfg(feature = "with-time")]
        ColumnValueKind::TimeDate => {
            let text = require_text(val, col)?;
            let d = time::Date::parse(
                text.trim(),
                &time::format_description::well_known::Iso8601::PARSING,
            )
            .map_err(|e| {
                DbErr::Type(format!("Column '{col}': invalid time::Date '{text}': {e}"))
            })?;
            Ok(SeaValue::TimeDate(Some(d)))
        }
        #[cfg(feature = "with-time")]
        ColumnValueKind::TimeTime => {
            let text = require_text(val, col)?;
            let t = time::Time::parse(
                text.trim(),
                &time::format_description::well_known::Iso8601::PARSING,
            )
            .map_err(|e| {
                DbErr::Type(format!("Column '{col}': invalid time::Time '{text}': {e}"))
            })?;
            Ok(SeaValue::TimeTime(Some(t)))
        }
        #[cfg(feature = "with-time")]
        ColumnValueKind::TimeDateTime => {
            let text = require_text(val, col)?;
            let normalized = text.trim().replace(' ', "T");
            let dt = time::PrimitiveDateTime::parse(
                &normalized,
                &time::format_description::well_known::Iso8601::PARSING,
            )
            .map_err(|e| {
                DbErr::Type(format!(
                    "Column '{col}': invalid PrimitiveDateTime '{text}': {e}"
                ))
            })?;
            Ok(SeaValue::TimeDateTime(Some(dt)))
        }
        #[cfg(feature = "with-time")]
        ColumnValueKind::TimeDateTimeWithTimeZone => {
            let text = require_text(val, col)?;
            let normalized = text.trim().replace(' ', "T");
            let dt = time::OffsetDateTime::parse(
                &normalized,
                &time::format_description::well_known::Rfc3339,
            )
            .or_else(|_| {
                time::PrimitiveDateTime::parse(
                    &normalized,
                    &time::format_description::well_known::Iso8601::PARSING,
                )
                .map(time::PrimitiveDateTime::assume_utc)
            })
            .map_err(|e| {
                DbErr::Type(format!(
                    "Column '{col}': invalid OffsetDateTime '{text}': {e}"
                ))
            })?;
            Ok(SeaValue::TimeDateTimeWithTimeZone(Some(dt)))
        }
    }
}

fn typed_null(kind: ColumnValueKind) -> SeaValue {
    match kind {
        ColumnValueKind::Bool => SeaValue::Bool(None),
        ColumnValueKind::TinyInt => SeaValue::TinyInt(None),
        ColumnValueKind::SmallInt => SeaValue::SmallInt(None),
        ColumnValueKind::Int => SeaValue::Int(None),
        ColumnValueKind::BigInt => SeaValue::BigInt(None),
        ColumnValueKind::TinyUnsigned => SeaValue::TinyUnsigned(None),
        ColumnValueKind::SmallUnsigned => SeaValue::SmallUnsigned(None),
        ColumnValueKind::Unsigned => SeaValue::Unsigned(None),
        ColumnValueKind::BigUnsigned => SeaValue::BigUnsigned(None),
        ColumnValueKind::Float => SeaValue::Float(None),
        ColumnValueKind::Double => SeaValue::Double(None),
        ColumnValueKind::Char => SeaValue::Char(None),
        ColumnValueKind::String => SeaValue::String(None),
        ColumnValueKind::Bytes => SeaValue::Bytes(None),
        #[cfg(feature = "with-json")]
        ColumnValueKind::Json => SeaValue::Json(None),
        #[cfg(feature = "with-uuid")]
        ColumnValueKind::Uuid => SeaValue::Uuid(None),
        #[cfg(feature = "with-rust_decimal")]
        ColumnValueKind::Decimal => SeaValue::Decimal(None),
        #[cfg(feature = "with-chrono")]
        ColumnValueKind::ChronoDate => SeaValue::ChronoDate(None),
        #[cfg(feature = "with-chrono")]
        ColumnValueKind::ChronoTime => SeaValue::ChronoTime(None),
        #[cfg(feature = "with-chrono")]
        ColumnValueKind::ChronoDateTime => SeaValue::ChronoDateTime(None),
        #[cfg(feature = "with-chrono")]
        ColumnValueKind::ChronoDateTimeUtc => SeaValue::ChronoDateTimeUtc(None),
        #[cfg(feature = "with-chrono")]
        ColumnValueKind::ChronoDateTimeLocal => SeaValue::ChronoDateTimeLocal(None),
        #[cfg(feature = "with-chrono")]
        ColumnValueKind::ChronoDateTimeWithTimeZone => SeaValue::ChronoDateTimeWithTimeZone(None),
        #[cfg(feature = "with-time")]
        ColumnValueKind::TimeDate => SeaValue::TimeDate(None),
        #[cfg(feature = "with-time")]
        ColumnValueKind::TimeTime => SeaValue::TimeTime(None),
        #[cfg(feature = "with-time")]
        ColumnValueKind::TimeDateTime => SeaValue::TimeDateTime(None),
        #[cfg(feature = "with-time")]
        ColumnValueKind::TimeDateTimeWithTimeZone => SeaValue::TimeDateTimeWithTimeZone(None),
    }
}

#[cfg(feature = "with-chrono")]
fn parse_chrono_fixed(s: &str) -> Result<chrono::DateTime<chrono::FixedOffset>, String> {
    chrono::DateTime::parse_from_rfc3339(s)
        .or_else(|_| chrono::DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f%:z"))
        .or_else(|_| chrono::DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%:z"))
        .or_else(|_| chrono::DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f%#z"))
        .map_err(|e| e.to_string())
}

#[cfg(feature = "with-chrono")]
fn parse_chrono_naive_datetime(s: &str) -> Result<chrono::NaiveDateTime, String> {
    chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f"))
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S"))
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S"))
        .or_else(|_| chrono::DateTime::parse_from_rfc3339(s).map(|dt| dt.naive_utc()))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_fractional_real_truncation_to_int() {
        let cfg = TypeMappingConfig::default();
        let err = turso_value_to_sea(
            TursoValue::Real(3.75),
            Some("integer"),
            "count",
            &cfg,
            false,
        )
        .expect_err("fractional real must not silently truncate");
        assert!(err.to_string().contains("truncate"));
    }

    #[test]
    fn coerces_integer_affinity_value_in_float_column() {
        let cfg = TypeMappingConfig::default();
        let v = turso_value_to_sea(TursoValue::Integer(0), Some("double"), "score", &cfg, false)
            .expect("integer 0 in double column");
        assert_eq!(v, SeaValue::Double(Some(0.0)));
    }

    #[test]
    fn maps_seaql_migrations_applied_at_to_bigint_even_with_integer_decl() {
        let cfg = TypeMappingConfig::default();
        let v = turso_value_to_sea(
            TursoValue::Integer(1_770_000_000),
            Some("integer"),
            "applied_at",
            &cfg,
            true,
        )
        .expect("applied_at");
        assert_eq!(v, SeaValue::BigInt(Some(1_770_000_000)));
    }

    #[test]
    fn maps_sqlite_schema_probe_booleans_to_bool() {
        let cfg = TypeMappingConfig::default();
        let probe_ctx = RowDecodeContext {
            is_seaql_migrations: false,
            is_schema_probe: true,
        };
        for col in ["has_table", "has_column", "has_index"] {
            assert_eq!(
                turso_value_to_sea_with_ctx(TursoValue::Integer(1), None, col, &cfg, probe_ctx)
                    .expect("probe true"),
                SeaValue::Bool(Some(true))
            );
            assert_eq!(
                turso_value_to_sea_with_ctx(TursoValue::Integer(0), None, col, &cfg, probe_ctx)
                    .expect("probe false"),
                SeaValue::Bool(Some(false))
            );
        }
        // Outside a schema probe query, typeless integer keeps BigInt mapping.
        assert_eq!(
            turso_value_to_sea(TursoValue::Integer(1), None, "has_table", &cfg, false)
                .expect("non-probe"),
            SeaValue::BigInt(Some(1))
        );
        // Even with probe_ctx, non-0/1 integers, NULL, TEXT, and declared-type columns are NOT coerced to Bool.
        assert_eq!(
            turso_value_to_sea_with_ctx(TursoValue::Integer(2), None, "has_table", &cfg, probe_ctx)
                .expect("non-bool int 2"),
            SeaValue::BigInt(Some(2))
        );
        assert_eq!(
            turso_value_to_sea_with_ctx(
                TursoValue::Integer(-1),
                None,
                "has_table",
                &cfg,
                probe_ctx
            )
            .expect("non-bool int -1"),
            SeaValue::BigInt(Some(-1))
        );
        assert_eq!(
            turso_value_to_sea_with_ctx(TursoValue::Null, None, "has_table", &cfg, probe_ctx)
                .expect("null stays untyped null"),
            SeaValue::String(None)
        );
        assert_eq!(
            turso_value_to_sea_with_ctx(
                TursoValue::Text("abc".to_string()),
                None,
                "has_table",
                &cfg,
                probe_ctx
            )
            .expect("text stays text"),
            SeaValue::String(Some("abc".to_string()))
        );
        assert_eq!(
            turso_value_to_sea_with_ctx(
                TursoValue::Integer(1),
                Some("integer"),
                "has_table",
                &cfg,
                probe_ctx
            )
            .expect("declared integer stays Int"),
            SeaValue::Int(Some(1))
        );
        // seaql_migrations.applied_at hint must NOT override non-integer declared types or typeless non-integer expressions.
        assert_eq!(
            turso_value_to_sea(
                TursoValue::Text("2026-01-01".to_string()),
                Some("TEXT"),
                "applied_at",
                &cfg,
                true
            )
            .expect("text applied_at"),
            SeaValue::String(Some("2026-01-01".to_string()))
        );
        assert_eq!(
            turso_value_to_sea(
                TursoValue::Text("unknown".to_string()),
                None,
                "applied_at",
                &cfg,
                true
            )
            .expect("typeless text applied_at"),
            SeaValue::String(Some("unknown".to_string()))
        );
    }

    #[test]
    fn rejects_u64_above_i64_max() {
        let err = sea_value_to_turso(&SeaValue::BigUnsigned(Some(u64::MAX)))
            .expect_err("u64::MAX must fail");
        assert!(err.to_string().contains("exceeds"));
    }

    #[test]
    fn covers_sea_query_sqlite_ddl_names() {
        let cfg = TypeMappingConfig::default();
        assert_eq!(
            infer_kind_from_decl_type("varbinary_blob(64)", &cfg),
            Some(ColumnValueKind::Bytes)
        );
        assert_eq!(
            infer_kind_from_decl_type("F32_BLOB(384)", &cfg),
            Some(ColumnValueKind::Bytes)
        );
        assert_eq!(
            infer_kind_from_decl_type("enum_text", &cfg),
            Some(ColumnValueKind::String)
        );
        #[cfg(feature = "with-json")]
        assert_eq!(
            infer_kind_from_decl_type("json_text", &cfg),
            Some(ColumnValueKind::Json)
        );
        #[cfg(feature = "with-uuid")]
        assert_eq!(
            infer_kind_from_decl_type("uuid_text", &cfg),
            Some(ColumnValueKind::Uuid)
        );
        #[cfg(feature = "with-chrono")]
        assert_eq!(
            infer_kind_from_decl_type("timestamp_with_timezone_text", &cfg),
            Some(ColumnValueKind::ChronoDateTimeUtc)
        );
    }

    #[cfg(feature = "with-time")]
    #[test]
    fn round_trips_time_types() {
        let mut cfg = TypeMappingConfig::default();
        cfg.column_hints
            .insert("d".to_string(), ColumnValueKind::TimeDate);
        cfg.column_hints
            .insert("t".to_string(), ColumnValueKind::TimeTime);
        cfg.column_hints
            .insert("dt".to_string(), ColumnValueKind::TimeDateTime);
        cfg.column_hints
            .insert("odt".to_string(), ColumnValueKind::TimeDateTimeWithTimeZone);

        let date = time::Date::from_calendar_date(2026, time::Month::December, 4).expect("date");
        let t = time::Time::from_hms_milli(14, 30, 5, 123).expect("time");
        let pdt = time::PrimitiveDateTime::new(date, t);
        let odt = pdt.assume_utc();

        let encoded_d = sea_value_to_turso(&SeaValue::TimeDate(Some(date))).expect("encode date");
        assert_eq!(
            turso_value_to_sea(encoded_d, Some("date_text"), "d", &cfg, false)
                .expect("decode date"),
            SeaValue::TimeDate(Some(date))
        );

        let encoded_t = sea_value_to_turso(&SeaValue::TimeTime(Some(t))).expect("encode time");
        assert_eq!(
            turso_value_to_sea(encoded_t, Some("time_text"), "t", &cfg, false)
                .expect("decode time"),
            SeaValue::TimeTime(Some(t))
        );

        let encoded_pdt =
            sea_value_to_turso(&SeaValue::TimeDateTime(Some(pdt))).expect("encode pdt");
        assert_eq!(
            turso_value_to_sea(encoded_pdt, Some("datetime_text"), "dt", &cfg, false)
                .expect("decode pdt"),
            SeaValue::TimeDateTime(Some(pdt))
        );

        let encoded_odt =
            sea_value_to_turso(&SeaValue::TimeDateTimeWithTimeZone(Some(odt))).expect("encode odt");
        assert_eq!(
            turso_value_to_sea(
                encoded_odt,
                Some("timestamp_with_timezone_text"),
                "odt",
                &cfg,
                false
            )
            .expect("decode odt"),
            SeaValue::TimeDateTimeWithTimeZone(Some(odt))
        );

        // Space-separated RFC3339 timestamp with explicit offset must also parse.
        let space_odt = turso_value_to_sea(
            TursoValue::Text("2026-12-04 14:30:05.123+00:00".to_string()),
            Some("timestamp_with_timezone_text"),
            "odt",
            &cfg,
            false,
        )
        .expect("decode space-separated offset timestamp");
        assert_eq!(space_odt, SeaValue::TimeDateTimeWithTimeZone(Some(odt)));
    }

    #[cfg(feature = "with-rust_decimal")]
    #[test]
    fn round_trips_decimal_values() {
        let cfg = TypeMappingConfig::default();
        let dec = rust_decimal::Decimal::new(123_456, 3);
        let encoded = sea_value_to_turso(&SeaValue::Decimal(Some(dec))).expect("encode decimal");
        let decoded = turso_value_to_sea(encoded, Some("real(10, 3)"), "amount", &cfg, false)
            .expect("decode decimal text");
        assert_eq!(decoded, SeaValue::Decimal(Some(dec)));

        // SQLite REAL affinity and scientific-notation text must also decode cleanly.
        let from_real = turso_value_to_sea(
            TursoValue::Real(12.5),
            Some("real(10, 2)"),
            "amount",
            &cfg,
            false,
        )
        .expect("decode decimal real");
        assert_eq!(
            from_real,
            SeaValue::Decimal(Some(rust_decimal::Decimal::new(125, 1)))
        );

        let from_sci = turso_value_to_sea(
            TursoValue::Text("1.25e-4".to_string()),
            Some("real_decimal"),
            "amount",
            &cfg,
            false,
        )
        .expect("decode scientific decimal");
        assert_eq!(
            from_sci,
            SeaValue::Decimal(Some(rust_decimal::Decimal::new(125, 6)))
        );
    }

    #[test]
    fn round_trips_char_and_unsigned_decl_types() {
        let mut cfg = TypeMappingConfig::default();
        cfg.column_hints
            .insert("flag".to_string(), ColumnValueKind::Char);
        let encoded = sea_value_to_turso(&SeaValue::Char(Some('A'))).expect("encode char");
        let decoded =
            turso_value_to_sea(encoded, Some("TEXT"), "flag", &cfg, false).expect("decode char");
        assert_eq!(decoded, SeaValue::Char(Some('A')));

        assert_eq!(
            infer_kind_from_decl_type("INT UNSIGNED", &cfg),
            Some(ColumnValueKind::Unsigned)
        );
        assert_eq!(
            infer_kind_from_decl_type("BIGINT UNSIGNED", &cfg),
            Some(ColumnValueKind::BigUnsigned)
        );
        assert_eq!(
            infer_kind_from_decl_type("CHARACTER VARYING(64)", &cfg),
            Some(ColumnValueKind::String)
        );
    }
}
