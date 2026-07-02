//! `to_strict_schema` — turn a `schemars` JSON Schema into Azure strict-Structured-Outputs form and
//! hash it CANONICALLY so `schema_sha256` is stable across machines (an unstable hash makes drift
//! detection lie). Strict rules (Azure "Supported schemas"): every object has
//! `additionalProperties:false`, EVERY property is `required`, optionals are nullable unions, and the
//! unsupported keywords (format/minimum/maximum/pattern/minLength/... plus schemars noise like
//! `title`/`$schema`) are stripped. `$ref`s into `definitions`/`$defs` are inlined (both the bare-ref
//! and the `allOf:[{$ref}]` metadata-wrap forms). Depth <= 5, total props <= 100.

use domain::{SchemaVersion, Sha256Digest};
use schemars::JsonSchema;
use serde_json::{Map, Value};

use crate::hash::sha256;

/// A strict schema + its canonical hash + version.
#[derive(Clone, Debug)]
pub struct StrictSchema {
    /// The strict schema document.
    pub json: Value,
    /// sha256 of the CANONICAL (sorted-key) serialization.
    pub sha256: Sha256Digest,
    /// The schema version tag.
    pub version: SchemaVersion,
}

impl StrictSchema {
    /// The canonical (sorted-key) JSON string — the exact bytes hashed + committed.
    #[must_use]
    pub fn canonical(&self) -> String {
        canonical(&self.json)
    }
}

/// A strict-schema post-processing failure.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum StrictSchemaError {
    /// A `$ref` pointed at an unknown definition.
    #[error("unknown $ref: {0}")]
    UnknownRef(String),
    /// Nesting exceeded Azure's depth cap (5).
    #[error("schema too deep (> 5 levels)")]
    TooDeep,
    /// Total object properties exceeded Azure's cap (100).
    #[error("too many properties (> 100)")]
    TooManyProps,
    /// An unexpected multi-branch `allOf` (not the single-`$ref` metadata wrap).
    #[error("unsupported allOf shape")]
    UnsupportedAllOf,
}

const MAX_DEPTH: usize = 5;
const MAX_PROPS: usize = 100;

/// Build a strict schema for a `schemars`-derived type, versioned `version`.
pub fn strict_schema_for<T: JsonSchema>(version: &str) -> Result<StrictSchema, StrictSchemaError> {
    let root =
        serde_json::to_value(schemars::schema_for!(T)).expect("RootSchema serializes to Value");
    to_strict_schema(root, version)
}

/// Turn a raw schemars schema `Value` into strict form + hash it.
pub fn to_strict_schema(schema: Value, version: &str) -> Result<StrictSchema, StrictSchemaError> {
    // schemars 0.8 emits nested types under `definitions` (refs `#/definitions/<Name>`); 1.x uses
    // `$defs`. Support both so a schemars bump doesn't silently break inlining.
    let defs = schema
        .get("definitions")
        .or_else(|| schema.get("$defs"))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));

    let mut root = schema;
    if let Some(obj) = root.as_object_mut() {
        obj.remove("definitions");
        obj.remove("$defs");
    }

    let strict = process(&root, &defs, 0)?;
    if count_props(&strict) > MAX_PROPS {
        return Err(StrictSchemaError::TooManyProps);
    }
    let sha256 = sha256(canonical(&strict).as_bytes());
    Ok(StrictSchema {
        json: strict,
        sha256,
        version: SchemaVersion(version.to_string()),
    })
}

/// Keywords Azure strict mode rejects/ignores + schemars noise, stripped everywhere.
const STRIP: &[&str] = &[
    "format",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "pattern",
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "uniqueItems",
    "minProperties",
    "maxProperties",
    "patternProperties",
    "propertyNames",
    "unevaluatedProperties",
    "unevaluatedItems",
    "contains",
    "title",
    "$schema",
    "default",
    "examples",
    "$id",
];

fn process(v: &Value, defs: &Value, depth: usize) -> Result<Value, StrictSchemaError> {
    if depth > MAX_DEPTH {
        return Err(StrictSchemaError::TooDeep);
    }

    // Inline a bare `$ref`.
    if let Some(r) = v.get("$ref").and_then(Value::as_str) {
        let name = r.rsplit('/').next().unwrap_or(r);
        let target = defs
            .get(name)
            .ok_or_else(|| StrictSchemaError::UnknownRef(r.to_string()))?;
        return process(target, defs, depth);
    }

    // Inline `allOf:[{$ref}]` (schemars wraps a required nested struct WITH metadata this way, since
    // draft-07 forbids siblings next to a bare $ref).
    if let Some(all) = v.get("allOf").and_then(Value::as_array) {
        if all.len() == 1 {
            return process(&all[0], defs, depth);
        }
        return Err(StrictSchemaError::UnsupportedAllOf);
    }

    // Nullable-union for optionals: `anyOf:[{$ref|schema}, {type:null}]` (Option<struct>). Keep the
    // union (a valid strict nullable), inlining each branch.
    if let Some(any) = v.get("anyOf").and_then(Value::as_array) {
        let branches = any
            .iter()
            .map(|b| process(b, defs, depth))
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Map::new();
        out.insert("anyOf".to_string(), Value::Array(branches));
        return Ok(Value::Object(out));
    }

    let mut obj = v.as_object().cloned().unwrap_or_default();
    for key in STRIP {
        obj.remove(*key);
    }

    // Recurse into object properties: additionalProperties:false + every prop required.
    if let Some(props) = obj.get("properties").and_then(Value::as_object).cloned() {
        let mut new_props = Map::new();
        let mut required = Vec::with_capacity(props.len());
        // Deterministic order (BTreeMap-backed serde_json::Map is already sorted, but be explicit).
        let mut keys: Vec<&String> = props.keys().collect();
        keys.sort();
        for k in keys {
            new_props.insert(k.clone(), process(&props[k], defs, depth + 1)?);
            required.push(Value::String(k.clone()));
        }
        obj.insert("properties".to_string(), Value::Object(new_props));
        obj.insert("required".to_string(), Value::Array(required));
        obj.insert("additionalProperties".to_string(), Value::Bool(false));
    }

    // Recurse into array items.
    if let Some(items) = obj.get("items").cloned() {
        obj.insert("items".to_string(), process(&items, defs, depth + 1)?);
    }

    Ok(Value::Object(obj))
}

/// Count total object properties (recursively) for the caps check.
fn count_props(v: &Value) -> usize {
    match v {
        Value::Object(m) => {
            let here = m
                .get("properties")
                .and_then(Value::as_object)
                .map_or(0, Map::len);
            here + m.values().map(count_props).sum::<usize>()
        }
        Value::Array(a) => a.iter().map(count_props).sum(),
        _ => 0,
    }
}

/// Canonical (sorted-key) JSON serialization — the exact bytes hashed, stable across machines
/// regardless of serde_json's `preserve_order` feature.
fn canonical(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_default(),
                        canonical(&m[*k])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(a) => {
            format!(
                "[{}]",
                a.iter().map(canonical).collect::<Vec<_>>().join(",")
            )
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dtos::PassADto;

    fn strict() -> StrictSchema {
        strict_schema_for::<PassADto>("v1").expect("strict schema")
    }

    /// The deliverable unit test: every object has additionalProperties:false, all props required,
    /// no stripped keyword survives, and the schema compiles under jsonschema.
    #[test]
    fn strict_invariants_hold_everywhere() {
        let s = strict();
        assert_no_ref(&s.json);
        assert_strict(&s.json);
        // jsonschema must accept the post-processed schema.
        jsonschema::validator_for(&s.json).expect("strict schema compiles");
    }

    #[test]
    fn hash_is_canonical_and_stable() {
        let a = strict();
        let b = strict();
        assert_eq!(a.sha256, b.sha256, "same input -> same hash");
        // Re-serialize the Value through serde_json (a different key order internally) and re-hash
        // via canonical -> identical, proving order-independence.
        let reparsed: Value =
            serde_json::from_str(&serde_json::to_string(&a.json).unwrap()).unwrap();
        assert_eq!(canonical(&reparsed), a.canonical());
    }

    #[test]
    fn optional_field_is_nullable_union() {
        // EntityDto.platform: Option<String> -> type:["string","null"] survives strictification.
        let s = strict();
        let entity_items = &s.json["properties"]["entities"]["items"];
        let platform = &entity_items["properties"]["platform"];
        // Either a nullable-union type array or an anyOf including null.
        let is_nullable = platform
            .get("type")
            .and_then(Value::as_array)
            .is_some_and(|t| t.iter().any(|x| x == "null"))
            || platform.get("anyOf").is_some();
        assert!(is_nullable, "optional field must be nullable: {platform}");
    }

    fn assert_no_ref(v: &Value) {
        match v {
            Value::Object(m) => {
                assert!(!m.contains_key("$ref"), "unresolved $ref: {v}");
                assert!(!m.contains_key("allOf"), "un-inlined allOf: {v}");
                m.values().for_each(assert_no_ref);
            }
            Value::Array(a) => a.iter().for_each(assert_no_ref),
            _ => {}
        }
    }

    fn assert_strict(v: &Value) {
        if let Value::Object(m) = v {
            for k in STRIP {
                assert!(!m.contains_key(*k), "stripped keyword survived: {k}");
            }
            if let Some(props) = m.get("properties").and_then(Value::as_object) {
                assert_eq!(
                    m.get("additionalProperties"),
                    Some(&Value::Bool(false)),
                    "object missing additionalProperties:false"
                );
                let required: Vec<&str> = m
                    .get("required")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                for key in props.keys() {
                    assert!(required.contains(&key.as_str()), "prop {key} not required");
                }
            }
            m.values().for_each(assert_strict);
        } else if let Value::Array(a) = v {
            a.iter().for_each(assert_strict);
        }
    }
}
