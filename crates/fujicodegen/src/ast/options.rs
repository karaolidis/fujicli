use std::collections::BTreeMap;

use serde::Deserialize;

use crate::ast::SpecKind;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FujiOption {
    pub id: String,
    pub spec: OptionSpec,
    #[serde(default)]
    pub codegen: Codegen,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Codegen {
    pub skip: bool,
    pub flaky: bool,
    pub resets: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum OptionSpec {
    Integer {
        name: String,
        category: Option<String>,
        rules: Option<NumericRules<i32>>,
        encoding: NumericEncoding,
        default: Option<i32>,
    },
    Float {
        name: String,
        category: Option<String>,
        rules: Option<NumericRules<f32>>,
        encoding: NumericEncoding,
        default: Option<f32>,
    },
    String {
        name: String,
        category: Option<String>,
        rules: Option<StringRules>,
        encoding: StringEncoding,
        default: Option<String>,
    },
    Enum {
        name: String,
        category: Option<String>,
        rules: EnumRules,
        encoding: EnumEncoding,
        default: Option<String>,
    },
}

impl OptionSpec {
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Integer { name, .. }
            | Self::Float { name, .. }
            | Self::String { name, .. }
            | Self::Enum { name, .. } => name,
        }
    }

    #[must_use]
    pub fn category(&self) -> Option<&str> {
        match self {
            Self::Integer { category, .. }
            | Self::Float { category, .. }
            | Self::String { category, .. }
            | Self::Enum { category, .. } => category.as_deref(),
        }
    }

    #[must_use]
    pub const fn kind(&self) -> SpecKind {
        match &self {
            Self::Integer { .. } => SpecKind::Integer,
            Self::Float { .. } => SpecKind::Float,
            Self::String { .. } => SpecKind::String,
            Self::Enum { .. } => SpecKind::Enum,
        }
    }

    #[must_use]
    pub const fn prop_code(&self) -> Option<u16> {
        match self {
            Self::Integer { encoding, .. } | Self::Float { encoding, .. } => encoding.prop_code(),
            Self::String { encoding, .. } => encoding.prop_code(),
            Self::Enum { encoding, .. } => encoding.prop_code(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, bound = "T: Deserialize<'de>")]
pub struct NumericRules<T> {
    pub min: Option<T>,
    pub max: Option<T>,
    pub step: Option<T>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StringRules {
    pub min_length: Option<u32>,
    pub max_length: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnumRules {
    pub variants: Vec<EnumVariant>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnumVariant {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum NumericEncoding {
    Raw {
        prop_code: Option<u16>,
    },
    Scale {
        prop_code: Option<u16>,
        spec: ScaleSpec,
    },
    Lookup {
        prop_code: Option<u16>,
        spec: LookupSpec,
    },
}

impl NumericEncoding {
    #[must_use]
    pub const fn prop_code(&self) -> Option<u16> {
        match self {
            Self::Raw { prop_code }
            | Self::Scale { prop_code, .. }
            | Self::Lookup { prop_code, .. } => *prop_code,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum StringEncoding {
    Raw { prop_code: Option<u16> },
}

impl StringEncoding {
    #[must_use]
    pub const fn prop_code(&self) -> Option<u16> {
        match self {
            Self::Raw { prop_code } => *prop_code,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum EnumEncoding {
    Lookup {
        prop_code: Option<u16>,
        spec: LookupSpec,
    },
}

impl EnumEncoding {
    #[must_use]
    pub const fn prop_code(&self) -> Option<u16> {
        match self {
            Self::Lookup { prop_code, .. } => *prop_code,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScaleSpec {
    pub scale: i32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LookupSpec {
    pub values: BTreeMap<String, LookupValue>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum LookupValue {
    Single(i32),
    Multi(Vec<i32>),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_option(json: &str) -> FujiOption {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn spec_helpers_report_consistently_across_variants() {
        let int = parse_option(
            r#"{ "id": "i", "spec": { "name": "I", "kind": "integer", "encoding": { "kind": "raw" } } }"#,
        );
        let flt = parse_option(
            r#"{ "id": "f", "spec": { "name": "F", "kind": "float", "encoding": { "kind": "scale", "spec": { "scale": 10 } } } }"#,
        );
        let s = parse_option(
            r#"{ "id": "s", "spec": { "name": "S", "kind": "string", "encoding": { "kind": "raw" } } }"#,
        );
        let e = parse_option(
            r#"{ "id": "e", "spec": { "name": "E", "kind": "enum", "rules": { "variants": [] }, "encoding": { "kind": "lookup", "spec": { "values": {} } } } }"#,
        );
        assert_eq!(int.spec.kind(), crate::ast::SpecKind::Integer);
        assert_eq!(flt.spec.kind(), crate::ast::SpecKind::Float);
        assert_eq!(s.spec.kind(), crate::ast::SpecKind::String);
        assert_eq!(e.spec.kind(), crate::ast::SpecKind::Enum);
        assert_eq!(int.spec.name(), "I");
        assert_eq!(e.spec.name(), "E");
    }
}
