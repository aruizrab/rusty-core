//! What the schema says about profiles that change a preset.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde_json::{Map, Value, json};

use super::{profiles::ProfileFile, traffic::StreamFile};
use crate::ProfileName;

/// A profile as somebody can write it: with all that it says, or as changes of a preset.
pub(super) struct WrittenProfile;

impl JsonSchema for WrittenProfile {
    fn schema_name() -> Cow<'static, str> {
        "WrittenProfile".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let whole = generator.subschema_for::<ProfileFile>();
        let changes = generator.subschema_for::<Changes>();
        json_schema!({
            "description": "What phones are and do by themselves, or how that differs from a preset.",
            "anyOf": [whole, changes],
        })
    }
}

/// The keys of a profile with `preset`.
struct Changes;

impl JsonSchema for Changes {
    fn schema_name() -> Cow<'static, str> {
        "ChangedPreset".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let mut schema = ProfileFile::json_schema(generator);
        let stream = generator.subschema_for::<ChangedStream>();
        let preset = generator.subschema_for::<ProfileName>();
        let about = "A preset with changes. Each key replaces the value of the preset, except that \
                     streams are changed one by one. `none` takes something out.";
        describe(&mut schema, about);
        if let Some(Value::Object(keys)) = schema.get_mut("properties") {
            keys.remove("based_on");
            if let Some(traffic) = keys.get_mut("traffic") {
                // The names of streams have one pattern.
                let streams = traffic.get_mut("patternProperties");
                if let Some(Value::Object(streams)) = streams {
                    let stream = stream.to_value();
                    streams.values_mut().for_each(|it| *it = stream.clone());
                }
            }
            keys.values_mut().for_each(or_none);
            let about = "The preset and its version, such as `simple_phone/1`. The command `rusty-core \
                         presets` lists them.";
            let preset = json!({"description": about, "allOf": [preset]});
            keys.insert("preset".to_owned(), preset);
        }
        schema.insert("required".to_owned(), json!(["preset"]));
        schema
    }
}

/// A stream of a preset with changes, or a new one.
struct ChangedStream;

impl JsonSchema for ChangedStream {
    fn schema_name() -> Cow<'static, str> {
        "ChangedStream".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let mut schema = StreamFile::json_schema(generator);
        let about = "What is different in this stream of the preset. A stream that the preset does \
                     not have needs all of its keys. `none` takes it out.";
        describe(&mut schema, about);
        schema.remove("required");
        if let Some(Value::Object(keys)) = schema.get_mut("properties") {
            keys.values_mut().for_each(or_none);
        }
        let mut stream = schema.to_value();
        or_none(&mut stream);
        Schema::try_from(stream).unwrap_or_default()
    }
}

fn describe(schema: &mut Schema, about: &str) {
    schema.insert("description".to_owned(), about.into());
}

/// Also allows `none`. There is no default, because what is left out is as in the preset.
fn or_none(schema: &mut Value) {
    let Value::Object(value) = schema else { return };
    value.remove("default");
    let mut whole = Map::new();
    whole.extend(value.remove_entry("description"));
    let value = std::mem::take(value);
    whole.insert("anyOf".to_owned(), json!([value, {"const": "none"}]));
    *schema = whole.into();
}
