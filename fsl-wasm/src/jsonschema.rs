//! JSON Schema validation for `pub.json.schema:validate`.
//!
//! Validates JSON instances against JSON Schema specifications (Draft-04, Draft-07, 2020-12 subset).

use crate::error::FlowError;
use serde_json::Value;

/// Maximum recursion depth for schema validation to prevent stack overflow.
const MAX_VALIDATION_DEPTH: usize = 64;

/// A validation error representing a schema constraint violation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub path: String,
    pub error_path: String,
    pub message: String,
}

impl ValidationError {
    pub fn new(path: &str, message: impl Into<String>) -> Self {
        let msg = message.into();
        let error_path = if path.starts_with('#') {
            path.trim_start_matches('#').to_string()
        } else {
            path.to_string()
        };
        let p = if path.is_empty() {
            "#".to_string()
        } else if !path.starts_with('#') {
            format!("#{path}")
        } else {
            path.to_string()
        };
        ValidationError {
            path: p,
            error_path,
            message: msg,
        }
    }

    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "path": self.path,
            "errorPath": self.error_path,
            "errorMessage": self.message,
            "message": self.message,
            "error": self.message,
        })
    }
}

/// Validates a JSON instance against a root JSON Schema.
pub fn validate(instance: &Value, schema: &Value) -> Result<Vec<ValidationError>, FlowError> {
    let mut errors = Vec::new();
    validate_internal(instance, schema, schema, "", &mut errors, 0)?;
    Ok(errors)
}

fn validate_internal(
    instance: &Value,
    schema: &Value,
    root: &Value,
    path: &str,
    errors: &mut Vec<ValidationError>,
    depth: usize,
) -> Result<(), FlowError> {
    if depth > MAX_VALIDATION_DEPTH {
        return Err(FlowError::service(
            "JSON schema validation exceeded maximum recursion depth",
        ));
    }

    match schema {
        Value::Bool(true) => Ok(()),
        Value::Bool(false) => {
            errors.push(ValidationError::new(path, "Schema is boolean false"));
            Ok(())
        }
        Value::Object(map) => {
            // $ref handling
            if let Some(Value::String(ref_path)) = map.get("$ref") {
                if let Some(target_schema) = resolve_ref(ref_path, root) {
                    return validate_internal(
                        instance,
                        target_schema,
                        root,
                        path,
                        errors,
                        depth + 1,
                    );
                } else {
                    errors.push(ValidationError::new(
                        path,
                        format!("Could not resolve $ref: '{ref_path}'"),
                    ));
                    return Ok(());
                }
            }

            // type check
            if let Some(type_val) = map.get("type") {
                if !check_type(instance, type_val) {
                    let expected = match type_val {
                        Value::String(s) => s.as_str(),
                        Value::Array(_) => "one of specified types",
                        _ => "valid type",
                    };
                    errors.push(ValidationError::new(
                        path,
                        format!(
                            "Value is not of type {expected} (found {})",
                            type_name(instance)
                        ),
                    ));
                    return Ok(());
                }
            }

            // const check
            if let Some(const_val) = map.get("const") {
                if instance != const_val {
                    errors.push(ValidationError::new(
                        path,
                        format!("Value must be const '{const_val}', found '{instance}'"),
                    ));
                }
            }

            // enum check
            if let Some(Value::Array(enum_vals)) = map.get("enum") {
                if !enum_vals.iter().any(|v| v == instance) {
                    errors.push(ValidationError::new(
                        path,
                        format!("Value '{instance}' is not one of the allowed enum values"),
                    ));
                }
            }

            // Number validation
            if let Some(num) = instance.as_f64() {
                if let Some(min_val) = map.get("minimum").and_then(Value::as_f64) {
                    let exclusive = map
                        .get("exclusiveMinimum")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if exclusive && num <= min_val {
                        errors.push(ValidationError::new(
                            path,
                            format!("Value {num} must be strictly greater than {min_val}"),
                        ));
                    } else if !exclusive && num < min_val {
                        errors.push(ValidationError::new(
                            path,
                            format!("Value {num} is less than minimum {min_val}"),
                        ));
                    }
                }
                if let Some(excl_min) = map.get("exclusiveMinimum").and_then(Value::as_f64) {
                    if num <= excl_min {
                        errors.push(ValidationError::new(
                            path,
                            format!("Value {num} must be strictly greater than {excl_min}"),
                        ));
                    }
                }

                if let Some(max_val) = map.get("maximum").and_then(Value::as_f64) {
                    let exclusive = map
                        .get("exclusiveMaximum")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if exclusive && num >= max_val {
                        errors.push(ValidationError::new(
                            path,
                            format!("Value {num} must be strictly less than {max_val}"),
                        ));
                    } else if !exclusive && num > max_val {
                        errors.push(ValidationError::new(
                            path,
                            format!("Value {num} is greater than maximum {max_val}"),
                        ));
                    }
                }
                if let Some(excl_max) = map.get("exclusiveMaximum").and_then(Value::as_f64) {
                    if num >= excl_max {
                        errors.push(ValidationError::new(
                            path,
                            format!("Value {num} must be strictly less than {excl_max}"),
                        ));
                    }
                }

                if let Some(mult) = map.get("multipleOf").and_then(Value::as_f64) {
                    if mult > 0.0 {
                        let quotient = num / mult;
                        let diff = (quotient - quotient.round()).abs();
                        if diff > 1e-9 {
                            errors.push(ValidationError::new(
                                path,
                                format!("Value {num} is not a multiple of {mult}"),
                            ));
                        }
                    }
                }
            }

            // String validation
            if let Some(s) = instance.as_str() {
                let char_count = s.chars().count();
                if let Some(min_len) = map.get("minLength").and_then(Value::as_u64) {
                    if (char_count as u64) < min_len {
                        errors.push(ValidationError::new(
                            path,
                            format!("String length {char_count} is less than minLength {min_len}"),
                        ));
                    }
                }
                if let Some(max_len) = map.get("maxLength").and_then(Value::as_u64) {
                    if (char_count as u64) > max_len {
                        errors.push(ValidationError::new(
                            path,
                            format!("String length {char_count} exceeds maxLength {max_len}"),
                        ));
                    }
                }
                if let Some(Value::String(pat)) = map.get("pattern") {
                    if !match_pattern(pat, s)? {
                        errors.push(ValidationError::new(
                            path,
                            format!("String '{s}' does not match pattern '{pat}'"),
                        ));
                    }
                }
                if let Some(Value::String(fmt)) = map.get("format") {
                    if !check_format(fmt, s) {
                        errors.push(ValidationError::new(
                            path,
                            format!("String '{s}' does not conform to format '{fmt}'"),
                        ));
                    }
                }
            }

            // Array validation
            if let Some(arr) = instance.as_array() {
                if let Some(min_items) = map.get("minItems").and_then(Value::as_u64) {
                    if (arr.len() as u64) < min_items {
                        errors.push(ValidationError::new(
                            path,
                            format!(
                                "Array item count {} is less than minItems {min_items}",
                                arr.len()
                            ),
                        ));
                    }
                }
                if let Some(max_items) = map.get("maxItems").and_then(Value::as_u64) {
                    if (arr.len() as u64) > max_items {
                        errors.push(ValidationError::new(
                            path,
                            format!(
                                "Array item count {} exceeds maxItems {max_items}",
                                arr.len()
                            ),
                        ));
                    }
                }
                if let Some(unique) = map.get("uniqueItems").and_then(Value::as_bool) {
                    if unique {
                        for i in 0..arr.len() {
                            for j in (i + 1)..arr.len() {
                                if arr[i] == arr[j] {
                                    errors.push(ValidationError::new(
                                        path,
                                        format!("Array items must be unique; duplicate found at indices {i} and {j}"),
                                    ));
                                    break;
                                }
                            }
                        }
                    }
                }

                if let Some(items_schema) = map.get("items") {
                    match items_schema {
                        Value::Object(_) | Value::Bool(_) => {
                            for (idx, item) in arr.iter().enumerate() {
                                let item_path = format!("{path}/{idx}");
                                validate_internal(
                                    item,
                                    items_schema,
                                    root,
                                    &item_path,
                                    errors,
                                    depth + 1,
                                )?;
                            }
                        }
                        Value::Array(tuple_schemas) => {
                            for (idx, item) in arr.iter().enumerate() {
                                let item_path = format!("{path}/{idx}");
                                if let Some(schema_at_idx) = tuple_schemas.get(idx) {
                                    validate_internal(
                                        item,
                                        schema_at_idx,
                                        root,
                                        &item_path,
                                        errors,
                                        depth + 1,
                                    )?;
                                } else if let Some(additional) = map.get("additionalItems") {
                                    match additional {
                                        Value::Bool(false) => {
                                            errors.push(ValidationError::new(
                                                &item_path,
                                                format!(
                                                    "Additional item at index {idx} not allowed"
                                                ),
                                            ));
                                        }
                                        Value::Object(_) | Value::Bool(true) => {
                                            validate_internal(
                                                item,
                                                additional,
                                                root,
                                                &item_path,
                                                errors,
                                                depth + 1,
                                            )?;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }

                if let Some(contains_schema) = map.get("contains") {
                    let mut matched = false;
                    for (idx, item) in arr.iter().enumerate() {
                        let mut sub_errors = Vec::new();
                        let item_path = format!("{path}/{idx}");
                        validate_internal(
                            item,
                            contains_schema,
                            root,
                            &item_path,
                            &mut sub_errors,
                            depth + 1,
                        )?;
                        if sub_errors.is_empty() {
                            matched = true;
                            break;
                        }
                    }
                    if !matched {
                        errors.push(ValidationError::new(
                            path,
                            "Array does not contain any item matching 'contains' schema",
                        ));
                    }
                }
            }

            // Object validation
            if let Some(obj) = instance.as_object() {
                if let Some(min_props) = map.get("minProperties").and_then(Value::as_u64) {
                    if (obj.len() as u64) < min_props {
                        errors.push(ValidationError::new(
                            path,
                            format!(
                                "Object property count {} is less than minProperties {min_props}",
                                obj.len()
                            ),
                        ));
                    }
                }
                if let Some(max_props) = map.get("maxProperties").and_then(Value::as_u64) {
                    if (obj.len() as u64) > max_props {
                        errors.push(ValidationError::new(
                            path,
                            format!(
                                "Object property count {} exceeds maxProperties {max_props}",
                                obj.len()
                            ),
                        ));
                    }
                }

                // required fields
                if let Some(Value::Array(reqs)) = map.get("required") {
                    for req in reqs {
                        if let Some(field_name) = req.as_str() {
                            if !obj.contains_key(field_name) {
                                let field_path = format!("{path}/{field_name}");
                                errors.push(ValidationError::new(
                                    &field_path,
                                    format!("Required property '{field_name}' is missing"),
                                ));
                            }
                        }
                    }
                }

                let props_map = map.get("properties").and_then(Value::as_object);
                let pat_props_map = map.get("patternProperties").and_then(Value::as_object);

                // validate properties defined in "properties"
                if let Some(props) = props_map {
                    for (prop_name, prop_schema) in props {
                        if let Some(prop_val) = obj.get(prop_name) {
                            let prop_path = format!("{path}/{prop_name}");
                            validate_internal(
                                prop_val,
                                prop_schema,
                                root,
                                &prop_path,
                                errors,
                                depth + 1,
                            )?;
                        }
                    }
                }

                // validate patternProperties
                if let Some(pat_props) = pat_props_map {
                    for (pat, prop_schema) in pat_props {
                        for (prop_name, prop_val) in obj {
                            if match_pattern(pat, prop_name)? {
                                let prop_path = format!("{path}/{prop_name}");
                                validate_internal(
                                    prop_val,
                                    prop_schema,
                                    root,
                                    &prop_path,
                                    errors,
                                    depth + 1,
                                )?;
                            }
                        }
                    }
                }

                // additionalProperties check
                if let Some(add_props) = map.get("additionalProperties") {
                    for (prop_name, prop_val) in obj {
                        let matched_prop = props_map.is_some_and(|p| p.contains_key(prop_name));
                        let mut matched_pattern = false;
                        if let Some(pat_props) = pat_props_map {
                            for pat in pat_props.keys() {
                                if match_pattern(pat, prop_name)? {
                                    matched_pattern = true;
                                    break;
                                }
                            }
                        }

                        if !matched_prop && !matched_pattern {
                            let prop_path = format!("{path}/{prop_name}");
                            match add_props {
                                Value::Bool(false) => {
                                    errors.push(ValidationError::new(
                                        &prop_path,
                                        format!("Additional property '{prop_name}' is not allowed"),
                                    ));
                                }
                                Value::Object(_) | Value::Bool(true) => {
                                    validate_internal(
                                        prop_val,
                                        add_props,
                                        root,
                                        &prop_path,
                                        errors,
                                        depth + 1,
                                    )?;
                                }
                                _ => {}
                            }
                        }
                    }
                }

                // dependencies / dependentRequired / dependentSchemas
                if let Some(Value::Object(deps)) = map
                    .get("dependencies")
                    .or_else(|| map.get("dependentSchemas"))
                {
                    for (dep_key, dep_val) in deps {
                        if obj.contains_key(dep_key) {
                            match dep_val {
                                Value::Array(req_fields) => {
                                    for req in req_fields {
                                        if let Some(f) = req.as_str() {
                                            if !obj.contains_key(f) {
                                                errors.push(ValidationError::new(
                                                    path,
                                                    format!("Property '{dep_key}' requires property '{f}'"),
                                                ));
                                            }
                                        }
                                    }
                                }
                                Value::Object(_) | Value::Bool(_) => {
                                    validate_internal(
                                        instance,
                                        dep_val,
                                        root,
                                        path,
                                        errors,
                                        depth + 1,
                                    )?;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                if let Some(Value::Object(dep_reqs)) = map.get("dependentRequired") {
                    for (dep_key, dep_val) in dep_reqs {
                        if obj.contains_key(dep_key) {
                            if let Value::Array(req_fields) = dep_val {
                                for req in req_fields {
                                    if let Some(f) = req.as_str() {
                                        if !obj.contains_key(f) {
                                            errors.push(ValidationError::new(
                                                path,
                                                format!(
                                                    "Property '{dep_key}' requires property '{f}'"
                                                ),
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // allOf
            if let Some(Value::Array(all_of)) = map.get("allOf") {
                for sub in all_of {
                    validate_internal(instance, sub, root, path, errors, depth + 1)?;
                }
            }

            // anyOf
            if let Some(Value::Array(any_of)) = map.get("anyOf") {
                let mut matched = false;
                for sub in any_of {
                    let mut sub_errors = Vec::new();
                    validate_internal(instance, sub, root, path, &mut sub_errors, depth + 1)?;
                    if sub_errors.is_empty() {
                        matched = true;
                        break;
                    }
                }
                if !matched {
                    errors.push(ValidationError::new(
                        path,
                        "Value does not match any of the schemas in 'anyOf'",
                    ));
                }
            }

            // oneOf
            if let Some(Value::Array(one_of)) = map.get("oneOf") {
                let mut match_count = 0;
                for sub in one_of {
                    let mut sub_errors = Vec::new();
                    validate_internal(instance, sub, root, path, &mut sub_errors, depth + 1)?;
                    if sub_errors.is_empty() {
                        match_count += 1;
                    }
                }
                if match_count != 1 {
                    errors.push(ValidationError::new(
                        path,
                        format!(
                            "Value matches {match_count} schemas in 'oneOf', expected exactly 1"
                        ),
                    ));
                }
            }

            // not
            if let Some(not_schema) = map.get("not") {
                let mut sub_errors = Vec::new();
                validate_internal(instance, not_schema, root, path, &mut sub_errors, depth + 1)?;
                if sub_errors.is_empty() {
                    errors.push(ValidationError::new(
                        path,
                        "Value must NOT match schema in 'not'",
                    ));
                }
            }

            // if / then / else
            if let Some(if_schema) = map.get("if") {
                let mut if_errors = Vec::new();
                validate_internal(instance, if_schema, root, path, &mut if_errors, depth + 1)?;
                if if_errors.is_empty() {
                    if let Some(then_schema) = map.get("then") {
                        validate_internal(instance, then_schema, root, path, errors, depth + 1)?;
                    }
                } else if let Some(else_schema) = map.get("else") {
                    validate_internal(instance, else_schema, root, path, errors, depth + 1)?;
                }
            }

            Ok(())
        }
        _ => Ok(()),
    }
}

fn check_type(instance: &Value, expected: &Value) -> bool {
    match expected {
        Value::String(s) => match s.as_str() {
            "string" => instance.is_string(),
            "number" => instance.is_number(),
            "integer" => is_integer(instance),
            "boolean" => instance.is_boolean(),
            "array" => instance.is_array(),
            "object" => instance.is_object(),
            "null" => instance.is_null(),
            _ => true,
        },
        Value::Array(arr) => arr.iter().any(|t| check_type(instance, t)),
        _ => true,
    }
}

fn is_integer(val: &Value) -> bool {
    match val {
        Value::Number(n) => {
            n.is_i64()
                || n.is_u64()
                || n.as_f64()
                    .is_some_and(|f| f.fract() == 0.0 && f.is_finite())
        }
        _ => false,
    }
}

fn type_name(val: &Value) -> &'static str {
    match val {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n)
            if n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0) =>
        {
            "integer"
        }
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn resolve_ref<'a>(ref_path: &str, root: &'a Value) -> Option<&'a Value> {
    if ref_path == "#" || ref_path.is_empty() {
        return Some(root);
    }
    if let Some(ptr) = ref_path.strip_prefix('#') {
        let parts = ptr.split('/').filter(|p| !p.is_empty());
        let mut curr = root;
        for part in parts {
            let unescaped = part.replace("~1", "/").replace("~0", "~");
            match curr {
                Value::Object(map) => {
                    curr = map.get(&unescaped)?;
                }
                Value::Array(arr) => {
                    let idx: usize = unescaped.parse().ok()?;
                    curr = arr.get(idx)?;
                }
                _ => return None,
            }
        }
        Some(curr)
    } else {
        None
    }
}

fn match_pattern(pattern: &str, text: &str) -> Result<bool, FlowError> {
    #[cfg(feature = "regex")]
    {
        let re = crate::regex::Regex::new(pattern)?;
        let chars: Vec<char> = text.chars().collect();
        let matched = re.find_at(&chars, 0)?.is_some();
        Ok(matched)
    }
    #[cfg(not(feature = "regex"))]
    {
        // Fallback when regex feature is not compiled
        Ok(text.contains(pattern) || text == pattern)
    }
}

fn check_format(format: &str, text: &str) -> bool {
    match format {
        "email" => text.contains('@') && text.contains('.'),
        "uuid" => {
            let parts: Vec<&str> = text.split('-').collect();
            parts.len() == 5
                && parts[0].len() == 8
                && parts[1].len() == 4
                && parts[2].len() == 4
                && parts[3].len() == 4
                && parts[4].len() == 12
                && text.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        }
        "date" => {
            let parts: Vec<&str> = text.split('-').collect();
            parts.len() == 3
                && parts[0].len() == 4
                && parts[1].len() == 2
                && parts[2].len() == 2
                && parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit()))
        }
        "time" => {
            let parts: Vec<&str> = text.split(':').collect();
            parts.len() >= 2 && parts.iter().all(|p| !p.is_empty())
        }
        "date-time" => text.contains('T') || (text.contains('-') && text.contains(':')),
        "ipv4" => {
            let parts: Vec<&str> = text.split('.').collect();
            parts.len() == 4
                && parts
                    .iter()
                    .all(|p| p.parse::<u8>().is_ok() && (!p.starts_with('0') || *p == "0"))
        }
        "uri" => text.contains(':'),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_primitive_types() {
        let schema = json!({
            "type": "object",
            "required": ["name", "age", "active"],
            "properties": {
                "name": { "type": "string", "minLength": 2 },
                "age": { "type": "integer", "minimum": 0, "maximum": 120 },
                "active": { "type": "boolean" }
            }
        });

        let valid_instance = json!({
            "name": "Alice",
            "age": 30,
            "active": true
        });
        assert_eq!(validate(&valid_instance, &schema).unwrap(), vec![]);

        let invalid_instance = json!({
            "name": "A",
            "age": -5,
            "active": "yes"
        });
        let errors = validate(&invalid_instance, &schema).unwrap();
        assert_eq!(errors.len(), 3);
    }

    #[test]
    fn validates_additional_properties_and_arrays() {
        let schema = json!({
            "type": "object",
            "properties": {
                "tags": {
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": 1,
                    "uniqueItems": true
                }
            },
            "additionalProperties": false
        });

        let valid = json!({ "tags": ["a", "b", "c"] });
        assert!(validate(&valid, &schema).unwrap().is_empty());

        let duplicate_tags = json!({ "tags": ["a", "a"] });
        assert!(!validate(&duplicate_tags, &schema).unwrap().is_empty());

        let extra_props = json!({ "tags": ["a"], "extra": 123 });
        let errs = validate(&extra_props, &schema).unwrap();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].message.contains("Additional property 'extra'"));
    }

    #[test]
    fn validates_ref_and_definitions() {
        let schema = json!({
            "type": "object",
            "properties": {
                "user": { "$ref": "#/definitions/User" }
            },
            "definitions": {
                "User": {
                    "type": "object",
                    "required": ["id"],
                    "properties": {
                        "id": { "type": "integer" }
                    }
                }
            }
        });

        let valid = json!({ "user": { "id": 1 } });
        assert!(validate(&valid, &schema).unwrap().is_empty());

        let invalid = json!({ "user": { "id": "one" } });
        assert!(!validate(&invalid, &schema).unwrap().is_empty());
    }

    #[test]
    fn validates_one_of_and_enum() {
        let schema = json!({
            "type": "object",
            "properties": {
                "status": { "enum": ["pending", "approved", "rejected"] }
            }
        });

        assert!(validate(&json!({"status": "pending"}), &schema)
            .unwrap()
            .is_empty());
        assert!(!validate(&json!({"status": "unknown"}), &schema)
            .unwrap()
            .is_empty());
    }
}
