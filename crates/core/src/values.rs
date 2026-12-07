//! Primitive value types from `docs/design/15-data-model.md` §2.2.
//!
//! These are the single source of truth for Rust, the engine sidecar and the
//! front-end. `cargo run -p transly-core --bin export-contracts` projects them
//! into `contracts/schema.json`, so a change here is a contract change.

use schemars::gen::SchemaGenerator;
use schemars::schema::{ArrayValidation, InstanceType, Schema, SchemaObject, StringValidation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Result of a semantic check that JSON Schema cannot express.
pub type Validation = Result<(), &'static str>;

/// Boundary checks applied after typed deserialization.
pub trait Validate {
    fn validate(&self) -> Validation;
}

pub fn required_nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

macro_rules! pattern_string {
    ($name:ident, $pattern:literal, $check:expr) => {
        pattern_string!($name, $pattern, $check, None);
    };
    ($name:ident, $pattern:literal, $check:expr, $format:expr) => {
        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl TryFrom<String> for $name {
            type Error = String;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                if ($check)(&value) {
                    Ok(Self(value))
                } else {
                    Err(concat!("invalid ", stringify!($name)).to_string())
                }
            }
        }
        impl TryFrom<&str> for $name {
            type Error = String;
            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::try_from(value.to_string())
            }
        }
        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl JsonSchema for $name {
            fn schema_name() -> String {
                stringify!($name).to_string()
            }
            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                SchemaObject {
                    instance_type: Some(InstanceType::String.into()),
                    format: ($format).map(|value: &'static str| value.to_string()),
                    string: Some(Box::new(StringValidation {
                        pattern: Some($pattern.to_string()),
                        ..Default::default()
                    })),
                    ..Default::default()
                }
                .into()
            }
        }
        impl Validate for $name {
            fn validate(&self) -> Validation {
                Ok(())
            }
        }
    };
}

macro_rules! sized_string {
    ($name:ident, $min:literal, $max:literal, $check:expr) => {
        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl TryFrom<String> for $name {
            type Error = String;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                if ($check)(&value) {
                    Ok(Self(value))
                } else {
                    Err(concat!("invalid ", stringify!($name)).to_string())
                }
            }
        }
        impl TryFrom<&str> for $name {
            type Error = String;
            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::try_from(value.to_string())
            }
        }
        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl JsonSchema for $name {
            fn schema_name() -> String {
                stringify!($name).to_string()
            }
            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                SchemaObject {
                    instance_type: Some(InstanceType::String.into()),
                    string: Some(Box::new(StringValidation {
                        min_length: Some($min),
                        max_length: Some($max),
                        ..Default::default()
                    })),
                    ..Default::default()
                }
                .into()
            }
        }
        impl Validate for $name {
            fn validate(&self) -> Validation {
                Ok(())
            }
        }
    };
}

/// Persisted entity identity: canonical lowercase UUIDv7.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(String);
pattern_string!(
    Id,
    "^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}(?![\\s\\S])",
    |s: &str| {
        s.len() == 36
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-')
            && uuid::Uuid::parse_str(s).map_or(false, |u| {
                u.get_version_num() == 7
                    && u.get_variant() == uuid::Variant::RFC4122
                    && u.hyphenated().to_string() == s
            })
    }
);

/// `sha256:` followed by 64 lowercase hex characters.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Digest(String);
pattern_string!(Digest, "^sha256:[0-9a-f]{64}(?![\\s\\S])", |s: &str| {
    s.len() == 71
        && s.starts_with("sha256:")
        && s[7..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
});
impl Digest {
    pub fn of_hex(hex: &str) -> Result<Self, String> {
        Self::try_from(format!("sha256:{hex}"))
    }
}

/// RFC3339 UTC timestamp with millisecond precision, for example
/// `2026-12-04T00:00:00.000Z`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Time(String);
pattern_string!(
    Time,
    "^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\\.[0-9]{3}Z(?![\\s\\S])",
    |s: &str| is_timestamp(s),
    Some("date-time")
);

/// BCP47 language tag. `und` is allowed for an unknown source language only.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Lang(String);
pattern_string!(Lang, "^[A-Za-z]{2,8}(-[A-Za-z0-9]{1,8})*(?![\\s\\S])", |s: &str| {
    if !(2..=35).contains(&s.len()) {
        return false;
    }
    let mut parts = s.split('-');
    let first = parts.next().unwrap_or("");
    (2..=8).contains(&first.len())
        && first.bytes().all(|b| b.is_ascii_alphabetic())
        && parts.all(|p| {
            (1..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric())
        })
});
impl Lang {
    /// Target languages are concrete: `und` is rejected there.
    pub fn is_unknown(&self) -> bool {
        self.0.eq_ignore_ascii_case("und")
    }
}

/// Short user-visible identifier: non-empty and at most 1024 UTF-8 bytes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Label(String);
sized_string!(Label, 1, 1024, |s: &str| !s.is_empty() && s.len() <= 1024);

/// Hotkey accelerator, for example `CmdOrCtrl+Shift+Space`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Accelerator(String);
pattern_string!(Accelerator, "^(?!\\+)(?!.*\\+\\+)[A-Za-z0-9+, -]*[A-Za-z0-9, -](?![\\s\\S])", |s: &str| {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || b == b'+' || b == b',' || b == b'-' || b == b' '
        })
        && !s.starts_with('+')
        && !s.ends_with('+')
        && !s.contains("++")
});

/// Page or image point. Both values are normalized to `[0, 1]`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "PointTuple", into = "PointTuple")]
pub struct Point {
    x: f64,
    y: f64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
pub struct PointTuple(pub f64, pub f64);

impl JsonSchema for Point {
    fn schema_name() -> String {
        "Point".to_string()
    }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        SchemaObject {
            instance_type: Some(InstanceType::Array.into()),
            array: Some(Box::new(ArrayValidation {
                items: Some(Schema::Object(SchemaObject {
                    instance_type: Some(InstanceType::Number.into()),
                    number: Some(Box::new(schemars::schema::NumberValidation {
                        minimum: Some(0.0),
                        maximum: Some(1.0),
                        ..Default::default()
                    })),
                    ..Default::default()
                }).into()),
                min_items: Some(2),
                max_items: Some(2),
                ..Default::default()
            })),
            ..Default::default()
        }
        .into()
    }
}

impl Point {
    pub fn new(x: f64, y: f64) -> Result<Self, &'static str> {
        if unit(x) && unit(y) {
            Ok(Self { x, y })
        } else {
            Err("INVALID_GEOMETRY")
        }
    }
    pub fn x(&self) -> f64 {
        self.x
    }
    pub fn y(&self) -> f64 {
        self.y
    }
}

impl TryFrom<PointTuple> for Point {
    type Error = &'static str;
    fn try_from(v: PointTuple) -> Result<Self, Self::Error> {
        Self::new(v.0, v.1)
    }
}

impl From<Point> for PointTuple {
    fn from(v: Point) -> Self {
        Self(v.x, v.y)
    }
}

impl Validate for Point {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

/// Axis-aligned normalized bounding box: `0 <= x0 < x1 <= 1`, `0 <= y0 < y1 <= 1`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "BBoxFields", into = "BBoxFields")]
pub struct BBox {
    #[schemars(range(min = 0.0, max = 1.0))]
    x0: f64,
    #[schemars(range(min = 0.0, max = 1.0))]
    y0: f64,
    #[schemars(range(min = 0.0, max = 1.0))]
    x1: f64,
    #[schemars(range(min = 0.0, max = 1.0))]
    y1: f64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BBoxFields {
    #[schemars(range(min = 0.0, max = 1.0))]
    pub x0: f64,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub y0: f64,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub x1: f64,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub y1: f64,
}

impl BBox {
    pub fn new(x0: f64, y0: f64, x1: f64, y1: f64) -> Result<Self, &'static str> {
        Self::try_from(BBoxFields { x0, y0, x1, y1 })
    }
    pub fn x0(&self) -> f64 {
        self.x0
    }
    pub fn y0(&self) -> f64 {
        self.y0
    }
    pub fn x1(&self) -> f64 {
        self.x1
    }
    pub fn y1(&self) -> f64 {
        self.y1
    }
}

impl TryFrom<BBoxFields> for BBox {
    type Error = &'static str;
    fn try_from(v: BBoxFields) -> Result<Self, Self::Error> {
        let finite = v.x0.is_finite() && v.y0.is_finite() && v.x1.is_finite() && v.y1.is_finite();
        if finite
            && unit(v.x0)
            && unit(v.y0)
            && unit(v.x1)
            && unit(v.y1)
            && v.x0 < v.x1
            && v.y0 < v.y1
        {
            Ok(Self {
                x0: v.x0,
                y0: v.y0,
                x1: v.x1,
                y1: v.y1,
            })
        } else {
            Err("INVALID_GEOMETRY")
        }
    }
}

impl From<BBox> for BBoxFields {
    fn from(v: BBox) -> Self {
        Self {
            x0: v.x0,
            y0: v.y0,
            x1: v.x1,
            y1: v.y1,
        }
    }
}

impl Validate for BBox {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

/// Clockwise polygon of at least three non-collinear points, at most 512 points.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Point>", into = "Vec<Point>")]
pub struct Polygon(Vec<Point>);

impl Polygon {
    pub fn new(points: Vec<Point>) -> Result<Self, &'static str> {
        if !(3..=512).contains(&points.len()) {
            return Err("INVALID_GEOMETRY");
        }
        let area: f64 = points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .take(points.len())
            .map(|(a, b)| a.x * b.y - b.x * a.y)
            .sum();
        if area.abs() < 1e-9 {
            return Err("INVALID_GEOMETRY");
        }
        Ok(Self(points))
    }
    pub fn points(&self) -> &[Point] {
        &self.0
    }
}

impl TryFrom<Vec<Point>> for Polygon {
    type Error = &'static str;
    fn try_from(value: Vec<Point>) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<Polygon> for Vec<Point> {
    fn from(value: Polygon) -> Self {
        value.0
    }
}

impl JsonSchema for Polygon {
    fn schema_name() -> String {
        "Polygon".to_string()
    }
    fn json_schema(gen: &mut SchemaGenerator) -> Schema {
        SchemaObject {
            instance_type: Some(InstanceType::Array.into()),
            array: Some(Box::new(ArrayValidation {
                items: Some(gen.subschema_for::<Point>().into()),
                min_items: Some(3),
                max_items: Some(512),
                ..Default::default()
            })),
            ..Default::default()
        }
        .into()
    }
}

impl Validate for Polygon {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

/// Half-open Unicode scalar range `[start, end)` inside one source or target text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RangeFields", into = "RangeFields")]
pub struct Range {
    start: u32,
    end: u32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RangeFields {
    pub start: u32,
    pub end: u32,
}

impl Range {
    pub fn new(start: u32, end: u32) -> Result<Self, &'static str> {
        if start <= end {
            Ok(Self { start, end })
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
    pub fn start(&self) -> u32 {
        self.start
    }
    pub fn end(&self) -> u32 {
        self.end
    }
}

impl TryFrom<RangeFields> for Range {
    type Error = &'static str;
    fn try_from(v: RangeFields) -> Result<Self, Self::Error> {
        Self::new(v.start, v.end)
    }
}

impl From<Range> for RangeFields {
    fn from(v: Range) -> Self {
        Self {
            start: v.start,
            end: v.end,
        }
    }
}

impl Validate for Range {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

/// Structural position inside a document, for example `[page, panel, bubble, line]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<u32>", into = "Vec<u32>")]
pub struct ContainerPath(Vec<u32>);

impl ContainerPath {
    pub fn new(segments: Vec<u32>) -> Result<Self, &'static str> {
        if segments.len() <= 16 {
            Ok(Self(segments))
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
    pub fn segments(&self) -> &[u32] {
        &self.0
    }
}

impl TryFrom<Vec<u32>> for ContainerPath {
    type Error = &'static str;
    fn try_from(value: Vec<u32>) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<ContainerPath> for Vec<u32> {
    fn from(value: ContainerPath) -> Self {
        value.0
    }
}

impl JsonSchema for ContainerPath {
    fn schema_name() -> String {
        "ContainerPath".to_string()
    }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        SchemaObject {
            instance_type: Some(InstanceType::Array.into()),
            array: Some(Box::new(ArrayValidation {
                items: Some(Schema::Object(SchemaObject {
                    instance_type: Some(InstanceType::Integer.into()),
                    number: Some(Box::new(schemars::schema::NumberValidation {
                        minimum: Some(0.0),
                        ..Default::default()
                    })),
                    ..Default::default()
                }).into()),
                max_items: Some(16),
                ..Default::default()
            })),
            ..Default::default()
        }
        .into()
    }
}

impl Validate for ContainerPath {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

fn unit(value: f64) -> bool {
    value.is_finite() && (0.0..=1.0).contains(&value)
}

/// Relative asset path: no absolute prefix, no `..`, no NUL, no backslash.
pub fn validate_relative_path(path: &str) -> Validation {
    if path.is_empty() || path.len() > 1024 {
        return Err("INVALID_ARGUMENT");
    }
    if path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\0')
        || path.contains('\\')
        || path.contains(':')
    {
        return Err("INVALID_ARGUMENT");
    }
    if path.bytes().any(|b| b < 0x20) {
        return Err("INVALID_ARGUMENT");
    }
    if path.split('/').any(|part| part.is_empty() || part == ".." || part == ".") {
        return Err("INVALID_ARGUMENT");
    }
    Ok(())
}

/// Strict `YYYY-MM-DDTHH:MM:SS.mmmZ` check without date library tolerance.
fn is_timestamp(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 24 {
        return false;
    }
    let digits = |range: std::ops::Range<usize>| b[range].iter().all(|c| c.is_ascii_digit());
    let number = |range: std::ops::Range<usize>| -> u32 {
        b[range]
            .iter()
            .fold(0, |acc, c| acc * 10 + u32::from(*c - b'0'))
    };
    if !digits(0..4)
        || b[4] != b'-'
        || !digits(5..7)
        || b[7] != b'-'
        || !digits(8..10)
        || b[10] != b'T'
        || !digits(11..13)
        || b[13] != b':'
        || !digits(14..16)
        || b[16] != b':'
        || !digits(17..19)
        || b[19] != b'.'
        || !digits(20..23)
        || b[23] != b'Z'
    {
        return false;
    }
    let month = number(5..7);
    let day = number(8..10);
    let hour = number(11..13);
    let minute = number(14..16);
    let second = number(17..19);
    let year = number(0..4);
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=max_day).contains(&day) && hour <= 23 && minute <= 59 && second <= 59
}
