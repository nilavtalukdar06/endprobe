use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{Map, Value, json};

use super::answer::{Spec, sample_body, success_status};
use super::checks::{path_values, typed};
use crate::compat::{get, text, truthy};
use crate::models::{Id, MockServer, Time};
use crate::services::background::lock;
use crate::services::generation::sampling::{
    flatten, properties, property, required, sample_response, schema_type,
};
use crate::services::openapi::{Operation, resolve_refs};

const MAX_RECORDS: usize = 5_000;
const MAX_COLLECTIONS: usize = 5_000;
const TOTALS: [&str; 5] = ["total", "count", "total_count", "totalCount", "total_items"];

type Record = Map<String, Value>;

struct Remembered {
    resets: i64,
    spec_id: Id,
    collections: HashMap<String, Vec<Record>>,
}

static MEMORY: Mutex<Option<HashMap<Id, Remembered>>> = Mutex::new(None);

pub enum Outcome {
    Sample,
    Body(Value),
    NotFound(String),
}

struct Resource<'a> {
    list: Option<&'a Operation>,
    item: Value,
    id_field: String,
    key: String,
    wanted: Option<String>,
}

fn json_schema(spec: &Spec, operation: &Operation) -> Option<Value> {
    let status = success_status(operation).to_string();
    let content = operation.response_schema.get(&status)?["content"].as_object()?;
    let (_, schema) = content.iter().find(|(media, _)| media.contains("json"))?;
    Some(resolve_refs(&spec.document, schema).0)
}

fn parameter_of(item: &str) -> Option<(&str, &str)> {
    let (collection, last) = item.trim_end_matches('/').rsplit_once('/')?;
    let name = last.strip_prefix('{')?.strip_suffix('}')?;
    (!name.contains(['{', '}'])).then_some((collection, name))
}

fn resource<'a>(spec: &'a Spec, operation: &Operation, path: &str) -> Option<Resource<'a>> {
    let own = operation.path.trim_end_matches('/');
    let path = path.trim_end_matches('/');
    let is_collection =
        |other: &Operation| parameter_of(&other.path).is_some_and(|(c, _)| c == own);
    let (collection, item_path, wanted) =
        if let Some(other) = spec.operations.values().find(|other| is_collection(other)) {
            (own, other.path.as_str(), None)
        } else {
            let (collection, _) = parameter_of(&operation.path)?;
            let (_, id) = path.rsplit_once('/')?;
            (collection, operation.path.as_str(), Some(id.to_string()))
        };
    let find = |method: &str, wanted: &str| {
        spec.operations.values().find(|operation| {
            operation.method == method
                && operation.path.trim_end_matches('/') == wanted.trim_end_matches('/')
        })
    };
    let (list, create) = (find("GET", collection), find("POST", collection));
    if list.is_none() && create.is_none() {
        return None;
    }
    let (_, parameter) = parameter_of(item_path)?;
    let describing = [
        find("GET", item_path),
        create,
        find("PUT", item_path),
        find("PATCH", item_path),
    ];
    let (item, id_field) = describing.into_iter().flatten().find_map(|operation| {
        let schema = json_schema(spec, operation)?;
        let known = properties(&flatten(&schema));
        let names = [parameter, "id", "_id", "uuid"];
        let id = names.into_iter().find(|name| known.contains_key(*name))?;
        Some((schema, id.to_string()))
    })?;
    let key = if wanted.is_some() {
        path.rsplit_once('/')?.0
    } else {
        path
    };
    Some(Resource {
        list,
        item,
        id_field,
        key: key.to_string(),
        wanted,
    })
}

fn list_place(schema: &Value) -> Option<Option<String>> {
    let schema = flatten(schema);
    if schema_type(&schema) == Some("array") {
        return Some(None);
    }
    let holds_records = |schema: &Value| {
        let schema = flatten(schema);
        let items = schema.get("items").map(flatten).unwrap_or_default();
        schema_type(&schema) == Some("array") && schema_type(&items) == Some("object")
    };
    let properties = properties(&schema);
    let mut lists = properties
        .iter()
        .filter(|(_, schema)| holds_records(schema))
        .map(|(name, _)| name.clone());
    match (lists.next(), lists.next()) {
        (Some(name), None) => Some(Some(name)),
        _ => None,
    }
}

fn seed(spec: &Spec, resource: &Resource, parents: &[(String, String)]) -> Vec<Record> {
    let from_list = resource.list.and_then(|list| {
        let place = list_place(&json_schema(spec, list)?)?;
        let (body, is_example) = sample_body(spec, list, success_status(list))?;
        let records = match &place {
            Some(name) => get(&body, name)?,
            None => &body,
        };
        let records: Vec<_> = records
            .as_array()?
            .iter()
            .filter_map(Value::as_object)
            .filter(|record| record.get(&resource.id_field).is_some_and(truthy))
            .cloned()
            .collect();
        (is_example && !records.is_empty()).then_some(records)
    });
    if let Some(records) = from_list {
        return records;
    }
    let item = spec.operations.values().find(|operation| {
        operation.method == "GET"
            && parameter_of(&operation.path).is_some_and(|(collection, _)| {
                let list = resource.list.map(|list| list.path.trim_end_matches('/'));
                list == Some(collection)
            })
    });
    let example = item
        .and_then(|item| sample_body(spec, item, success_status(item)))
        .map(|(body, _)| body);
    let sample = example
        .filter(|body| get(body, &resource.id_field).is_some())
        .unwrap_or_else(|| sample_response(&resource.item));
    let Value::Object(mut record) = sample else {
        return Vec::new();
    };
    let schema = flatten(&resource.item);
    for (name, value) in parents {
        if let Some(schema) = get(&properties(&schema).into(), name) {
            record.insert(name.clone(), typed(schema, value));
        }
    }
    vec![record]
}

fn new_id(schema: &Map<String, Value>, records: &[Record], field: &str) -> Value {
    if schema_type(schema) == Some("integer") {
        let ids = records.iter().filter_map(|record| record[field].as_i64());
        return (ids.max().unwrap_or(0) + 1).into();
    }
    Id::new().to_string().into()
}

fn created(resource: &Resource, records: &[Record], sent: &Map<String, Value>) -> Record {
    let schema = flatten(&resource.item);
    let (known, needed) = (properties(&schema), required(&schema));
    let sample = sample_response(&resource.item);
    let mut record = Record::new();
    for name in known.keys() {
        let property = property(&schema, name);
        let is_date = property.get("format").is_some_and(|f| f == "date-time");
        let value = if *name == resource.id_field {
            match sent.get(name).filter(|id| truthy(id)) {
                Some(id) => id.clone(),
                None => new_id(&property, records, name),
            }
        } else if let Some(value) = sent.get(name) {
            value.clone()
        } else if is_date && (name.contains("creat") || name.contains("updat")) {
            format!("{}Z", Time::now().short().replace(' ', "T")).into()
        } else if let Some(default) = property.get("default") {
            default.clone()
        } else if needed.contains(name) || property.get("readOnly").is_some_and(truthy) {
            match get(&sample, name) {
                Some(value) => value.clone(),
                None => continue,
            }
        } else {
            continue;
        };
        if !property.get("writeOnly").is_some_and(truthy) {
            record.insert(name.clone(), value);
        }
    }
    record
}

fn update(resource: &Resource, record: &mut Record, sent: &Map<String, Value>) {
    let schema = flatten(&resource.item);
    for (name, value) in sent {
        let property = property(&schema, name);
        let is_fixed = ["readOnly", "writeOnly"]
            .iter()
            .any(|key| property.get(*key).is_some_and(truthy));
        if !property.is_empty() && !is_fixed && *name != resource.id_field {
            record.insert(name.clone(), value.clone());
        }
    }
}

pub fn answer(
    spec: &Spec,
    mock: &MockServer,
    operation: &Operation,
    path: &str,
    body: &[u8],
) -> Outcome {
    let Some(resource) = resource(spec, operation, path) else {
        return Outcome::Sample;
    };
    let sent: Option<Map<String, Value>> = serde_json::from_slice(body).ok();
    let returns_record = |record: &Record| {
        let schema = json_schema(spec, operation).map(|schema| properties(&flatten(&schema)));
        match schema {
            Some(known) if known.contains_key(&resource.id_field) => {
                Outcome::Body(record.clone().into())
            }
            _ => Outcome::Sample,
        }
    };

    let mut memory = lock(&MEMORY);
    let memory = memory.get_or_insert_default();
    let remembered = memory
        .entry(mock.id)
        .and_modify(|remembered| {
            if remembered.resets != mock.resets || remembered.spec_id != spec.id {
                remembered.collections.clear();
            }
            (remembered.resets, remembered.spec_id) = (mock.resets, spec.id);
        })
        .or_insert_with(|| Remembered {
            resets: mock.resets,
            spec_id: spec.id,
            collections: HashMap::new(),
        });
    if remembered.collections.len() >= MAX_COLLECTIONS
        && !remembered.collections.contains_key(&resource.key)
    {
        return Outcome::Sample;
    }
    let records = remembered
        .collections
        .entry(resource.key.clone())
        .or_insert_with(|| {
            let template = match resource.wanted {
                Some(_) => operation.path.rsplit_once('/').map_or("", |(c, _)| c),
                None => operation.path.as_str(),
            };
            seed(spec, &resource, &path_values(template, &resource.key))
        });

    let Some(wanted) = &resource.wanted else {
        return match (operation.method.as_str(), sent) {
            ("GET", _) => list(spec, operation, records),
            ("POST", Some(sent)) => {
                let record = created(&resource, records, &sent);
                let id = record[&resource.id_field].clone();
                records.retain(|other| other.get(&resource.id_field) != Some(&id));
                if records.len() >= MAX_RECORDS {
                    records.remove(0);
                }
                records.push(record.clone());
                returns_record(&record)
            }
            _ => Outcome::Sample,
        };
    };
    let position = records
        .iter()
        .position(|record| text(&record[&resource.id_field]) == *wanted);
    let method = operation.method.as_str();
    if !["GET", "PUT", "PATCH", "DELETE"].contains(&method) {
        return Outcome::Sample;
    }
    let Some(position) = position else {
        return Outcome::NotFound(format!("Nothing with {} {wanted}", resource.id_field));
    };
    if method == "DELETE" {
        let record = records.remove(position);
        return returns_record(&record);
    }
    if let (true, Some(sent)) = (method != "GET", sent) {
        update(&resource, &mut records[position], &sent);
    }
    returns_record(&records[position])
}

fn list(spec: &Spec, operation: &Operation, records: &[Record]) -> Outcome {
    let place = json_schema(spec, operation).and_then(|schema| list_place(&schema));
    let sample = sample_body(spec, operation, success_status(operation));
    let (Some(place), Some((mut body, _))) = (place, sample) else {
        return Outcome::Sample;
    };
    let shown: Value = records.iter().cloned().map(Value::from).collect();
    match place {
        None => body = shown,
        Some(name) => {
            body[name] = shown;
            for total in TOTALS {
                if get(&body, total).is_some_and(Value::is_number) {
                    body[total] = json!(records.len());
                }
            }
        }
    }
    Outcome::Body(body)
}
