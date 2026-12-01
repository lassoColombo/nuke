//! The shape contract, over every fixture object:
//!
//! * a row's column list never depends on the object or on the cells:
//!   emptying every string, stringifying every number, nulling every leaf
//!   or emptying every array of the object, and nulling, emptying or
//!   marking every cell, changes values, never columns;
//! * wide starts with every compact column, in order, with the same value,
//!   and never repeats a column (`Record::push` does not deduplicate);
//! * a column named like a `--show-*` decorator holds the decorator's
//!   value, since `decorators::apply` steps aside for it;
//! * the schema types leaves only: the `full` object of every fixture is
//!   the raw object with some strings and numbers become dates, filesizes
//!   and ints, never another structure, whatever the mutation;
//! * a built-in's compact row is flat: every column a scalar or a list of
//!   scalars, so a list of objects renders one line per object. Records
//!   and lists of records are wide (nushell's table expands a nested table
//!   per row, which costs seconds over a thousand rows). A custom
//!   resource's columns are compact or wide as its CRD declares them, and
//!   a structure stays one.

use serde_json::Value as Json;

use super::{load_all, row, row_of};
use crate::columns::{builtin, schema};
use crate::decorators::DECORATORS;

#[derive(Clone, Copy, Debug)]
enum Mutation {
    EmptyStrings,
    StringifyNumbers,
    NullLeaves,
    EmptyArrays,
}

const MUTATIONS: [Mutation; 4] = [
    Mutation::EmptyStrings,
    Mutation::StringifyNumbers,
    Mutation::NullLeaves,
    Mutation::EmptyArrays,
];

fn mutated(object: &Json, mutation: Mutation) -> Json {
    let mut out = object.clone();
    mutate(&mut out, mutation);
    out
}

fn mutate(value: &mut Json, mutation: Mutation) {
    match value {
        Json::Object(map) => map.values_mut().for_each(|v| mutate(v, mutation)),
        Json::Array(items) => match mutation {
            Mutation::EmptyArrays => items.clear(),
            _ => items.iter_mut().for_each(|v| mutate(v, mutation)),
        },
        Json::String(s) => match mutation {
            Mutation::EmptyStrings => s.clear(),
            Mutation::NullLeaves => *value = Json::Null,
            _ => {}
        },
        Json::Number(n) => match mutation {
            Mutation::StringifyNumbers => *value = Json::String(n.to_string()),
            Mutation::NullLeaves => *value = Json::Null,
            _ => {}
        },
        Json::Bool(_) => {
            if let Mutation::NullLeaves = mutation {
                *value = Json::Null;
            }
        }
        Json::Null => {}
    }
}

/// The cells as the apiserver might print them for another object: all
/// null, all empty, all `<none>`, or absent altogether.
fn cell_variants(cells: &[Json]) -> Vec<Option<Vec<Json>>> {
    vec![
        Some(vec![Json::Null; cells.len()]),
        Some(vec![Json::String(String::new()); cells.len()]),
        Some(vec![Json::String("<none>".into()); cells.len()]),
        None,
    ]
}

#[test]
fn columns_never_depend_on_the_object_or_the_cells() {
    let mut violations = Vec::new();
    for (gvr, fixture) in load_all() {
        for item in &fixture.items {
            for wide in [false, true] {
                let baseline: Vec<String> =
                    row(&gvr, &fixture, item, wide).columns().cloned().collect();
                let cells = item.cells.as_deref();
                for mutation in MUTATIONS {
                    let object = mutated(&item.object, mutation);
                    let columns: Vec<String> = row_of(&gvr, &fixture, &object, cells, wide)
                        .columns()
                        .cloned()
                        .collect();
                    if columns != baseline {
                        violations.push(format!(
                            "{} {} ({mutation:?}, wide={wide}): {baseline:?} became {columns:?}",
                            gvr.key(),
                            item.id()
                        ));
                    }
                }
                for variant in cell_variants(cells.unwrap_or_default()) {
                    let columns: Vec<String> =
                        row_of(&gvr, &fixture, &item.object, variant.as_deref(), wide)
                            .columns()
                            .cloned()
                            .collect();
                    if columns != baseline {
                        violations.push(format!(
                            "{} {} (cells {variant:?}, wide={wide}): {baseline:?} became {columns:?}",
                            gvr.key(),
                            item.id()
                        ));
                    }
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "{} rows whose columns depend on the object or the cells:\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn wide_starts_with_compact() {
    let mut violations = Vec::new();
    for (gvr, fixture) in load_all() {
        for item in &fixture.items {
            let compact = row(&gvr, &fixture, item, false);
            let wide = row(&gvr, &fixture, item, true);
            let prefix: Vec<_> = wide.iter().take(compact.len()).collect();
            if prefix != compact.iter().collect::<Vec<_>>() {
                violations.push(format!(
                    "{} {}: compact {:?} vs wide {:?}",
                    gvr.key(),
                    item.id(),
                    compact.columns().collect::<Vec<_>>(),
                    wide.columns().take(compact.len()).collect::<Vec<_>>()
                ));
            }
            let mut seen = std::collections::HashSet::new();
            for col in wide.columns() {
                if !seen.insert(col) {
                    violations.push(format!(
                        "{} {}: duplicate column {col}",
                        gvr.key(),
                        item.id()
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "{} violations:\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn no_column_shadows_a_decorator() {
    let span = nu_protocol::Span::test_data();
    let mut violations = Vec::new();
    for (gvr, fixture) in load_all() {
        for item in &fixture.items {
            let wide = row(&gvr, &fixture, item, true);
            for d in DECORATORS {
                if let Some(v) = wide.get(d.column)
                    && *v != (d.value)(&item.object, span)
                {
                    violations.push(format!("{} {}: column {}", gvr.key(), item.id(), d.column));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "{} columns shadow a decorator with different data:\n{}",
        violations.len(),
        violations.join("\n")
    );
}

/// Whether `value` is a scalar or a list of scalars.
fn flat(value: &nu_protocol::Value) -> bool {
    use nu_protocol::Value;
    match value {
        Value::Record { .. } => false,
        Value::List { vals, .. } => vals
            .iter()
            .all(|v| !matches!(v, Value::Record { .. } | Value::List { .. })),
        _ => true,
    }
}

#[test]
fn compact_rows_are_flat() {
    let mut violations = Vec::new();
    for (gvr, fixture) in load_all() {
        if builtin::find(&gvr.group, &gvr.version, &gvr.plural).is_none() {
            continue;
        }
        for item in &fixture.items {
            let compact = row(&gvr, &fixture, item, false);
            for (column, value) in compact.iter() {
                if !flat(value) {
                    violations.push(format!("{} {}: {column}", gvr.key(), item.id()));
                }
            }
        }
    }
    violations.sort();
    violations.dedup();
    assert!(
        violations.is_empty(),
        "{} nested compact columns (make them wide, or read kubectl's cell):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

/// Where `typed` is not `raw` with only leaves retyped: the path.
fn retyped_beyond_leaves(typed: &nu_protocol::Value, raw: &nu_protocol::Value) -> Option<String> {
    use nu_protocol::Value;
    match (typed, raw) {
        (Value::Record { val: t, .. }, Value::Record { val: r, .. }) => {
            if t.columns().ne(r.columns()) {
                return Some(String::new());
            }
            t.iter()
                .zip(r.values())
                .find_map(|((key, t), r)| Some(format!(".{key}{}", retyped_beyond_leaves(t, r)?)))
        }
        (Value::List { vals: t, .. }, Value::List { vals: r, .. }) => match t.len() == r.len() {
            true => t
                .iter()
                .zip(r)
                .find_map(|(t, r)| Some(format!("[]{}", retyped_beyond_leaves(t, r)?))),
            false => Some(String::new()),
        },
        (
            Value::Date { .. } | Value::Filesize { .. } | Value::Int { .. },
            Value::String { .. } | Value::Int { .. } | Value::Float { .. },
        ) => None,
        (t, r) => (t != r).then(String::new),
    }
}

#[test]
fn the_schema_types_leaves_only() {
    use nu_protocol::{IntoValue, Value};
    let span = nu_protocol::Span::test_data();
    let mut violations = Vec::new();
    let mut dates = 0;
    for (gvr, fixture) in load_all() {
        let Some(shape) = &fixture.shape else {
            continue;
        };
        for item in &fixture.items {
            let full = |object: &Json| schema::value(Some(shape), object.clone(), None, span);
            let created = full(&item.object)
                .get_data_by_key("metadata")
                .and_then(|m| m.get_data_by_key("creationTimestamp"));
            match created {
                Some(Value::Date { .. }) => dates += 1,
                other => violations.push(format!(
                    "{} {}: creationTimestamp is {other:?}",
                    gvr.key(),
                    item.id()
                )),
            }
            let objects = MUTATIONS.iter().map(|m| mutated(&item.object, *m));
            for object in objects.chain([item.object.clone()]) {
                let raw = object.clone().into_value(span);
                if let Some(path) = retyped_beyond_leaves(&full(&object), &raw) {
                    violations.push(format!("{} {}: {path}", gvr.key(), item.id()));
                }
            }
        }
    }
    violations.sort();
    violations.dedup();
    assert!(dates > 0, "no fixture has a schema");
    assert!(
        violations.is_empty(),
        "{} objects the schema reshapes:\n{}",
        violations.len(),
        violations.join("\n")
    );
}
