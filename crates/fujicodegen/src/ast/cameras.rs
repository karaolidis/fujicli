use std::num::NonZeroU32;

use serde::{Deserialize, de::Error};

use crate::ast::Predicate;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Camera {
    pub id: String,
    pub spec: CameraSpec,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraSpec {
    pub name: String,
    pub sensor: String,
    pub processor: String,
    pub usb: Usb,
    pub features: Option<Features>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usb {
    pub vendor_id: u16,
    pub product_id: u16,
    pub chunk_size: NonZeroU32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Features {
    #[serde(default)]
    pub backup: bool,
    pub simulation: Option<Simulation>,
    pub render: Option<Render>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Simulation {
    pub slots: u32,
    pub settings: Vec<Setting>,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Render {
    pub fields: Vec<String>,
    #[serde(default)]
    pub requests: Vec<Request>,
    #[serde(default)]
    pub transformations: Vec<Transformation>,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub id: String,
    pub r#ref: String,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SpecKind {
    Integer,
    Float,
    String,
    Enum,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub r#ref: String,
    pub value: String,
    pub then: RequestThen,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestThen {
    Keep,
    Becomes(String),
}

impl<'de> Deserialize<'de> for Request {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            r#ref: String,
            value: String,
            #[serde(default)]
            keep: bool,
            #[serde(default)]
            becomes: Option<String>,
        }

        let raw = Raw::deserialize(deserializer)?;
        let then = match (raw.keep, raw.becomes) {
            (true, None) => RequestThen::Keep,
            (false, Some(value)) => RequestThen::Becomes(value),
            _ => {
                return Err(D::Error::custom(
                    "a request needs exactly one of keep and becomes",
                ));
            }
        };
        Ok(Self {
            r#ref: raw.r#ref,
            value: raw.value,
            then,
        })
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transformation {
    pub when: Option<Predicate>,
    pub apply: Vec<RawWrite>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawWrite {
    pub r#ref: String,
    pub value: RawValue,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum RawValue {
    Int(i64),
    Variant(String),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    #[serde(default)]
    pub severity: Severity,
    pub message: String,
    pub when: Predicate,
}

#[derive(Debug, Default, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    #[default]
    Error,
    Warning,
    Info,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse<T: serde::de::DeserializeOwned>(json: &str) -> T {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn request_keeps_or_becomes() {
        let keep: Request = parse(r#"{ "ref": "x", "value": "auto", "keep": true }"#);
        let becomes: Request = parse(r#"{ "ref": "x", "value": "fine_raw", "becomes": "fine" }"#);
        assert_eq!(keep.then, RequestThen::Keep);
        assert_eq!(becomes.then, RequestThen::Becomes("fine".into()));
    }
}
