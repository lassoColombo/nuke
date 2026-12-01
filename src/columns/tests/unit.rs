//! The column model on hand-written input: naming, the cell grammar, the
//! typing of a path's node, and resolution's three sources.

use nu_protocol::{Span, Value};
use serde_json::json;

use crate::columns::table::TableColumn;
use crate::columns::{Columns, PrinterColumn, column_name};

#[test]
fn kubectl_names_become_camel_case() {
    for (kubectl, nu) in [
        ("Name", "name"),
        ("Up-to-date", "upToDate"),
        ("External-IP", "externalIP"),
        ("Port(s)", "ports"),
        ("IPs Available", "ipsAvailable"),
        ("IPv4", "ipv4"),
        ("MissingPL", "missingPL"),
        ("OS-Image", "osImage"),
        ("CIDRs", "cidrs"),
        ("PV", "pv"),
        ("Cilium ID", "ciliumID"),
        ("CiliumInternalIP", "ciliumInternalIP"),
        ("Nominated Node", "nominatedNode"),
        ("Allowed Disruptions", "allowedDisruptions"),
        ("lastRestart", "lastRestart"),
        ("Sync Status", "syncStatus"),
    ] {
        assert_eq!(column_name(kubectl), nu, "{kubectl}");
    }
}

fn table(names: &[(&str, &str, i64)]) -> Vec<TableColumn> {
    names
        .iter()
        .map(|(name, ty, priority)| TableColumn {
            name: name.to_string(),
            r#type: ty.to_string(),
            format: String::new(),
            priority: *priority,
        })
        .collect()
}

fn printer(columns: &[(&str, &str, &str, i64)]) -> Vec<PrinterColumn> {
    columns
        .iter()
        .map(|(name, ty, path, priority)| PrinterColumn {
            name: name.to_string(),
            r#type: ty.to_string(),
            json_path: path.to_string(),
            priority: *priority,
        })
        .collect()
}

/// The row's columns as `name: rendered value` lines.
fn rendered(
    columns: &Columns,
    object: &serde_json::Value,
    cells: &[serde_json::Value],
    namespaced: bool,
    wide: bool,
) -> String {
    let span = Span::test_data();
    let rec = columns.row(object, Some(cells), namespaced, wide, span);
    super::render(&Value::record(rec, span))
}

#[test]
fn a_crd_column_reads_the_object_natively() {
    let columns = Columns::resolve(
        "example.io",
        "v1",
        "widgets",
        &table(&[
            ("Name", "string", 0),
            ("Ready", "string", 0),
            ("Hosts", "string", 0),
            ("Replicas", "integer", 0),
            ("Age", "date", 0),
            ("Note", "string", 1),
        ]),
        Some(&printer(&[
            ("Name", "string", ".metadata.name", 0),
            (
                "Ready",
                "string",
                ".status.conditions[?(@.type==\"Ready\")].status",
                0,
            ),
            ("Hosts", "string", ".spec.hosts", 0),
            ("Replicas", "integer", ".spec.replicas", 0),
            ("Age", "date", ".metadata.creationTimestamp", 0),
            ("Note", "string", ".spec.note", 1),
        ])),
        true,
        None,
    );
    let object = json!({
        "metadata": {"name": "w", "namespace": "ns", "creationTimestamp": "2026-01-02T03:04:05Z"},
        "spec": {"hosts": ["a", "b"], "replicas": 2.9},
        "status": {"conditions": [{"type": "Ready", "status": "True"}]}
    });
    let cells = [
        json!("w"),
        json!("True"),
        json!("[\"a\",\"b\"]"),
        json!(2),
        json!("3d"),
        json!(null),
    ];
    assert_eq!(
        rendered(&columns, &object, &cells, true, true),
        "name: \"w\"\nnamespace: \"ns\"\nready: true\nhosts:\n  - \"a\"\n  - \"b\"\nreplicas: 2\ncreated: 2026-01-02T03:04:05+00:00\nowner: null\nnote: null\n"
    );
    // Absent fields are nothing; a condition that has not decided too.
    let bare = json!({"metadata": {"name": "w"}, "status": {"conditions": [{"type": "Ready", "status": "Unknown"}]}});
    assert_eq!(
        rendered(&columns, &bare, &[], true, false),
        "name: \"w\"\nnamespace: null\nready: null\nhosts: null\nreplicas: null\ncreated: null\n"
    );
}

#[test]
fn an_unreadable_path_falls_back_to_the_cell() {
    let columns = Columns::resolve(
        "example.io",
        "v1",
        "widgets",
        &table(&[("Name", "string", 0), ("Odd", "string", 0)]),
        Some(&printer(&[
            ("Name", "string", ".metadata.name", 0),
            ("Odd", "string", ".spec.items[0,1]", 0),
        ])),
        false,
        None,
    );
    let object = json!({"metadata": {"name": "w"}});
    assert_eq!(
        rendered(
            &columns,
            &object,
            &[json!("w"), json!("from the cell")],
            false,
            false
        ),
        "name: \"w\"\nodd: \"from the cell\"\ncreated: null\n"
    );
}

/// A column the CRD computes with a CEL `expression` has no path: it reads
/// its cell, and the CRD's other columns keep reading the object.
#[test]
fn an_expression_column_reads_its_cell() {
    let crd = json!({"spec": {"versions": [{"name": "v1", "additionalPrinterColumns": [
        {"name": "Hosts", "type": "string", "jsonPath": ".spec.hosts"},
        {"name": "Summary", "type": "string", "expression": "self.spec.hosts.join(' ')"}
    ]}]}});
    let printer = &crate::columns::crd::columns_of(&crd)["v1"];
    let table = table(&[
        ("Name", "string", 0),
        ("Hosts", "string", 0),
        ("Summary", "string", 0),
    ]);
    assert!(!crate::columns::crd::stale(printer, &table));
    let columns = Columns::resolve(
        "example.io",
        "v1",
        "widgets",
        &table,
        Some(printer),
        false,
        None,
    );
    let object = json!({"metadata": {"name": "w"}, "spec": {"hosts": ["a", "b"]}});
    let cells = [json!("w"), json!("[\"a\",\"b\"]"), json!("a b")];
    assert_eq!(
        rendered(&columns, &object, &cells, false, false),
        "name: \"w\"\nhosts:\n  - \"a\"\n  - \"b\"\nsummary: \"a b\"\ncreated: null\n"
    );
}

#[test]
fn a_table_without_definitions_reads_its_cells() {
    let columns = Columns::resolve(
        "metrics.k8s.io",
        "v1beta1",
        "things",
        &table(&[
            ("Name", "string", 0),
            ("Count", "integer", 0),
            ("Ready", "string", 0),
            ("Empty", "string", 0),
            ("Marker", "string", 0),
            ("Flag", "boolean", 1),
        ]),
        None,
        false,
        None,
    );
    let object = json!({"metadata": {"name": "t"}});
    let cells = [
        json!("t"),
        json!(3),
        json!("False"),
        json!(""),
        json!("<none>"),
        json!(true),
    ];
    assert_eq!(
        rendered(&columns, &object, &cells, false, true),
        "name: \"t\"\ncount: 3\nready: false\nempty: null\nmarker: null\ncreated: null\nowner: null\nflag: true\n"
    );
}

#[test]
fn identity_columns_are_never_repeated() {
    let columns = Columns::resolve(
        "example.io",
        "v1",
        "widgets",
        &table(&[
            ("Name", "string", 0),
            ("Namespace", "string", 0),
            ("Age", "date", 0),
            ("Created At", "date", 0),
            ("Owner", "string", 0),
        ]),
        None,
        true,
        None,
    );
    // Owner is not nuke's owner: kept, under a name of its own.
    let names: Vec<&str> = columns.resolved().map(|(name, _, _)| name).collect();
    assert_eq!(names, ["ownerColumn"]);
    // A cluster-scoped resource may print a Namespace of its own (a
    // CiliumIdentity's).
    let columns = Columns::resolve(
        "cilium.io",
        "v2",
        "ciliumidentities",
        &table(&[("Name", "string", 0), ("Namespace", "string", 0)]),
        None,
        false,
        None,
    );
    let names: Vec<&str> = columns.resolved().map(|(name, _, _)| name).collect();
    assert_eq!(names, ["namespace"]);
}

#[test]
fn a_crd_integer_is_exact() {
    let columns = Columns::resolve(
        "example.io",
        "v1",
        "widgets",
        &[],
        Some(&printer(&[("Big", "integer", ".spec.big", 0)])),
        false,
        None,
    );
    let object = json!({"metadata": {"name": "w"}, "spec": {"big": 9007199254740993i64}});
    let rec = columns.row(&object, None, false, false, Span::test_data());
    assert_eq!(rec.get("big"), Some(&Value::test_int(9007199254740993)));
}

/// A `string` column over a record or a list is that structure, all the
/// way down, whether read from the object by its path or parsed from the
/// JSON text the apiserver printed in its cell: a CRD nuke may not read
/// (its row reads the cells) gives the row of one it can.
#[test]
fn a_crd_structure_reads_alike_from_its_path_and_its_cell() {
    let table = table(&[
        ("Name", "string", 0),
        ("Selector", "string", 0),
        ("Conditions", "string", 0),
        ("Hosts", "string", 0),
        ("Age", "date", 0),
    ]);
    let printer = printer(&[
        ("Selector", "string", ".spec.selector", 0),
        ("Conditions", "string", ".status.conditions", 0),
        ("Hosts", "string", ".spec.hosts", 0),
        ("Age", "date", ".metadata.creationTimestamp", 0),
    ]);
    let object = json!({
        "metadata": {"name": "w", "namespace": "ns", "creationTimestamp": "2026-01-02T03:04:05Z"},
        "spec": {"selector": {"matchLabels": {"app": "web"}}, "hosts": ["a", "b"]},
        "status": {"conditions": [{"type": "Ready", "status": "True"}]}
    });
    // As the apiserver printed them for this object.
    let cells = [
        json!("w"),
        json!(r#"{"matchLabels":{"app":"web"}}"#),
        json!(r#"[{"status":"True","type":"Ready"}]"#),
        json!(r#"["a","b"]"#),
        json!("3d"),
    ];
    let from_paths = Columns::resolve(
        "example.io",
        "v1",
        "widgets",
        &table,
        Some(&printer),
        true,
        None,
    );
    let from_cells = Columns::resolve("example.io", "v1", "widgets", &table, None, true, None);
    let expected = "name: \"w\"\nnamespace: \"ns\"\nselector:\n  matchLabels:\n    app: \"web\"\nconditions:\n  - status: \"True\"\n    type: \"Ready\"\nhosts:\n  - \"a\"\n  - \"b\"\n";
    let path_row = rendered(&from_paths, &object, &cells, true, false);
    assert!(path_row.starts_with(expected), "{path_row}");
    // The cells give the same structures; only `created` differs, the
    // cell's Age being dropped as an identity value.
    let cell_row = rendered(&from_cells, &object, &cells, true, false);
    assert!(cell_row.starts_with(expected), "{cell_row}");
}

/// Only a whole JSON object or array is a structure: other text in a
/// cell stays text.
#[test]
fn a_cell_is_a_structure_only_when_it_is_json() {
    use crate::columns::{Grammar, from_cell};
    let text = |s: &str| from_cell(Grammar::Text, &json!(s), Span::test_data());
    assert_eq!(
        text("[1,2]"),
        Value::test_list(vec![Value::test_int(1), Value::test_int(2)])
    );
    assert_eq!(text("[a, b]"), Value::test_string("[a, b]"));
    assert_eq!(text("{oops"), Value::test_string("{oops"));
    assert_eq!(text("\"quoted\""), Value::test_string("\"quoted\""));
    assert_eq!(text("<none>"), Value::test_nothing());
    assert_eq!(text("True"), Value::test_bool(true));
}

#[test]
fn a_cell_grammar_reads_a_leading_int() {
    let columns = Columns::resolve(
        "",
        "v1",
        "pods",
        &table(&[
            ("Name", "string", 0),
            ("Ready", "string", 0),
            ("Status", "string", 0),
            ("Restarts", "string", 0),
        ]),
        None,
        false,
        None,
    );
    let object = json!({"metadata": {"name": "p"}});
    let restarts = |cell: serde_json::Value| {
        let span = Span::test_data();
        let cells = [json!("p"), json!("1/1"), json!("Running"), cell];
        columns
            .row(&object, Some(&cells), false, false, span)
            .get("restarts")
            .cloned()
    };
    assert_eq!(restarts(json!("5 (3m ago)")), Some(Value::test_int(5)));
    assert_eq!(restarts(json!("0")), Some(Value::test_int(0)));
    assert_eq!(restarts(json!(7)), Some(Value::test_int(7)));
    assert_eq!(restarts(json!("")), Some(Value::test_nothing()));
}

/// A CRD column that only repeats an identity field is dropped, whatever
/// its name; one whose name is taken but whose value is its own is kept
/// under a suffix, and so is one named like a decorator.
#[test]
fn a_taken_name_keeps_its_column() {
    let columns = Columns::resolve(
        "example.io",
        "v1",
        "widgets",
        &table(&[]),
        Some(&printer(&[
            ("Age", "date", ".metadata.creationTimestamp", 0),
            ("Created", "date", ".status.createdAt", 0),
            ("Name", "string", ".spec.name", 0),
            ("Owner", "string", ".spec.owner", 0),
            ("Labels", "string", ".spec.labels", 0),
            ("Namespace", "string", ".metadata.namespace", 0),
            ("Resource", "string", ".metadata.name", 0),
        ])),
        true,
        None,
    );
    let names: Vec<&str> = columns.resolved().map(|(name, _, _)| name).collect();
    assert_eq!(
        names,
        ["createdColumn", "nameColumn", "ownerColumn", "labelsColumn"]
    );
}

/// Every built-in definition shows under its own name: a definition the
/// rename rule touches is a definition written wrong.
#[test]
fn every_builtin_definition_keeps_its_name() {
    for (group, version, plural, defs) in crate::columns::builtin::all() {
        let columns = Columns::resolve(group, version, plural, &[], None, true, None);
        let resolved: Vec<&str> = columns.resolved().map(|(name, _, _)| name).collect();
        let expected: Vec<String> = defs.iter().map(|d| column_name(&d.column().name)).collect();
        assert_eq!(resolved, expected, "{group}/{version}/{plural}");
    }
}
