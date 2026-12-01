use anyhow::Result;
use kube::Client;
use nu_plugin::{DynamicCompletionCall, EngineInterface, EvaluatedCall, PluginCommand};
// nu-plugin marks the dynamic-completion API experimental (deprecated) as a
// whole; implementing it is the only way to offer completions.
#[allow(deprecated)]
use nu_protocol::engine::{ArgType, ExperimentalMarker};
use nu_protocol::{
    Category, Filesize, IntoValue, LabeledError, PipelineData, Signature, Span, SyntaxShape, Type,
    Value,
};
use serde_json::Value as Json;

use crate::columns::schema::{self, Shapes};
use crate::columns::{OutputFormat, self_describing};
use crate::commands::{get_json, list_json};
use crate::completions::{
    complete_common_flag, complete_resource_instances, flag_str, positional_str, selection,
};
use crate::kube_env::{KubeEnv, cluster_flags};
use crate::plugin::NukePlugin;
use crate::values::{
    Concat, Date, json_array, json_cpu, json_date, json_i64, json_memory, json_str, meta_name,
    meta_namespace,
};

/// The metrics API both `top` views read.
const METRICS: &str = "/apis/metrics.k8s.io/v1beta1";
const METRICS_GROUP: &str = "metrics.k8s.io";
const METRICS_VERSION: &str = "v1beta1";

/// The `full` rows: the metrics objects themselves, typed by the schema's
/// shape of `kind` when the metrics API serves one.
fn full(items: Vec<Json>, kind: &str, shapes: Option<&Shapes>, span: Span) -> Vec<Value> {
    let api_version = format!("{METRICS_GROUP}/{METRICS_VERSION}");
    let shape = shapes.and_then(|shapes| shapes.kind(kind));
    items
        .into_iter()
        .map(|item| schema::value(shape, self_describing(item, &api_version, kind), None, span))
        .collect()
}

pub struct TopCommand;

// ---------------------------------------------------------------------------
// Node metrics record
// ---------------------------------------------------------------------------

/// `used / total` as a percentage, or `None` when either is unknown or
/// `total` is zero.
fn pct(used: Option<i64>, total: Option<i64>) -> Option<f64> {
    match (used?, total?) {
        (_, 0) => None,
        (used, total) => Some(used as f64 / total as f64 * 100.0),
    }
}

/// A filesize's byte count, for a percentage.
fn bytes(size: Option<Filesize>) -> Option<i64> {
    size.map(|size| size.get())
}

/// The columns of a `kubectl top node` row.
#[derive(IntoValue)]
struct NodeUsage<'a> {
    name: &'a str,
    timestamp: Option<Date>,
    cpu: Option<i64>,
    #[nu_value(rename = "cpu%")]
    cpu_pct: Option<f64>,
    memory: Option<Filesize>,
    #[nu_value(rename = "memory%")]
    memory_pct: Option<f64>,
}

/// The wide columns of a node row, after [`NodeUsage`]'s.
#[derive(IntoValue)]
struct NodeUsageWide {
    cpu_alloc: Option<i64>,
    memory_alloc: Option<Filesize>,
    swap: Option<Filesize>,
    #[nu_value(rename = "swap%")]
    swap_pct: Option<f64>,
}

/// One `kubectl top node` row: `metrics` is the node's `NodeMetrics`, or
/// `None` for a node metrics-server has not reported (kubectl prints
/// `<unknown>`; every usage column is nothing). Percentages are of the
/// node's allocatable; swap, behind kubectl's `--show-swap`, is wide-only
/// and taken against `status.nodeInfo.swap.capacity`.
fn node_row(
    name: &str,
    metrics: Option<&Json>,
    node: Option<&Json>,
    span: Span,
    format: OutputFormat,
) -> Value {
    let cpu = metrics.and_then(|m| json_cpu(m, &["usage", "cpu"]));
    let memory = metrics.and_then(|m| json_memory(m, &["usage", "memory"]));
    let cpu_alloc = node.and_then(|n| json_cpu(n, &["status", "allocatable", "cpu"]));
    let memory_alloc = node.and_then(|n| json_memory(n, &["status", "allocatable", "memory"]));

    let row = NodeUsage {
        name,
        timestamp: metrics.and_then(|m| json_date(m, &["timestamp"])),
        cpu,
        cpu_pct: pct(cpu, cpu_alloc),
        memory,
        memory_pct: pct(bytes(memory), bytes(memory_alloc)),
    };

    match format {
        OutputFormat::Wide => {
            let swap = metrics.and_then(|m| json_memory(m, &["usage", "swap"]));
            let swap_capacity =
                node.and_then(|n| json_i64(n, &["status", "nodeInfo", "swap", "capacity"]));
            let wide = NodeUsageWide {
                cpu_alloc,
                memory_alloc,
                swap,
                swap_pct: pct(bytes(swap), swap_capacity),
            };
            Concat(row, wide).into_value(span)
        }
        _ => row.into_value(span),
    }
}

// ---------------------------------------------------------------------------
// Pod metrics record
// ---------------------------------------------------------------------------

/// The columns of a `kubectl top pod` row.
#[derive(IntoValue)]
struct PodUsage<'a> {
    name: &'a str,
    namespace: Option<&'a str>,
    timestamp: Option<Date>,
    cpu: Option<i64>,
    memory: Option<Filesize>,
}

/// The wide column of a pod row: each container's usage.
#[derive(IntoValue)]
struct PodUsageWide<'a> {
    containers: Vec<ContainerUsage<'a>>,
}

#[derive(IntoValue)]
struct ContainerUsage<'a> {
    name: Option<&'a str>,
    cpu: Option<i64>,
    memory: Option<Filesize>,
}

/// Build a Nu record for a single `PodMetrics` object: the pod's usage is
/// the sum over its containers, like `kubectl top pod`.
fn pod_metrics_to_value(item: &Json, span: Span, format: OutputFormat) -> Value {
    let containers = json_array(item, &["containers"]);
    let usage: Vec<(Option<i64>, Option<Filesize>)> = containers
        .iter()
        .map(|c| {
            (
                json_cpu(c, &["usage", "cpu"]),
                json_memory(c, &["usage", "memory"]),
            )
        })
        .collect();
    // kubectl adds a zero quantity for a container without a reading, so
    // the pod's usage is the sum over the containers that reported one;
    // nothing only when none did.
    let total_cpu = usage
        .iter()
        .filter_map(|(cpu, _)| *cpu)
        .reduce(|a, b| a + b);
    let total_memory = usage
        .iter()
        .filter_map(|(_, memory)| bytes(*memory))
        .reduce(|a, b| a + b)
        .map(Filesize::new);

    let row = PodUsage {
        name: meta_name(item),
        namespace: meta_namespace(item),
        timestamp: json_date(item, &["timestamp"]),
        cpu: total_cpu,
        memory: total_memory,
    };

    match format {
        OutputFormat::Wide => {
            let wide = PodUsageWide {
                containers: containers
                    .iter()
                    .zip(usage)
                    .map(|(c, (cpu, memory))| ContainerUsage {
                        name: json_str(c, &["name"]).filter(|s| !s.is_empty()),
                        cpu,
                        memory,
                    })
                    .collect(),
            };
            Concat(row, wide).into_value(span)
        }
        _ => row.into_value(span),
    }
}

// ---------------------------------------------------------------------------
// Kubernetes API calls
// ---------------------------------------------------------------------------

async fn top_nodes(
    client: &Client,
    name: Option<&str>,
    shapes: Option<&Shapes>,
    span: Span,
    format: OutputFormat,
) -> Result<Vec<Value>> {
    let metrics = match name {
        Some(n) => vec![get_json(client, &format!("{METRICS}/nodes/{n}")).await?],
        None => list_json(client, &format!("{METRICS}/nodes")).await?,
    };
    if metrics.is_empty() {
        anyhow::bail!("metrics not available yet");
    }

    if format == OutputFormat::Full {
        return Ok(full(metrics, "NodeMetrics", shapes, span));
    }

    // Allocatable capacity comes from the Node objects themselves.
    let nodes = match name {
        Some(n) => vec![get_json(client, &format!("/api/v1/nodes/{n}")).await?],
        None => list_json(client, "/api/v1/nodes").await?,
    };
    let node = |name: &str| nodes.iter().find(|n| meta_name(n) == name);

    // kubectl's order: every reported node, then the nodes metrics-server
    // has no reading for.
    let reported = metrics.iter().map(|m| {
        let name = meta_name(m);
        node_row(name, Some(m), node(name), span, format)
    });
    let unreported = nodes
        .iter()
        .filter(|n| !metrics.iter().any(|m| meta_name(m) == meta_name(n)))
        .map(|n| node_row(meta_name(n), None, Some(n), span, format));
    Ok(reported.chain(unreported).collect())
}

async fn top_pods(
    client: &Client,
    name: Option<&str>,
    namespace: &str,
    all_namespaces: bool,
    shapes: Option<&Shapes>,
    span: Span,
    format: OutputFormat,
) -> Result<Vec<Value>> {
    let pods = match all_namespaces {
        true => format!("{METRICS}/pods"),
        false => format!("{METRICS}/namespaces/{namespace}/pods"),
    };
    let items = match name {
        Some(n) => vec![get_json(client, &format!("{pods}/{n}")).await?],
        None => list_json(client, &pods).await?,
    };

    if format == OutputFormat::Full {
        return Ok(full(items, "PodMetrics", shapes, span));
    }

    Ok(items
        .iter()
        .map(|item| pod_metrics_to_value(item, span, format))
        .collect())
}

async fn run_top(plugin: &NukePlugin, env: &KubeEnv, call: &EvaluatedCall) -> Result<PipelineData> {
    let resource: String = call.req(0)?;
    let name: Option<String> = call.opt(1)?;
    let namespace_flag: Option<String> = call.get_flag("namespace")?;
    let all_namespaces: bool = call.has_flag("all-namespaces")?;
    if name.is_some() && all_namespaces {
        anyhow::bail!("a resource cannot be retrieved by name across all namespaces");
    }
    let format =
        OutputFormat::from_flag(call)?.unwrap_or(OutputFormat::default_for(name.is_some()));
    let span = call.head;
    let selection = crate::kube_env::selection(call)?;
    let (config, client) = plugin.connect(env, &selection).await?;
    let namespace = namespace_flag.unwrap_or(config.default_namespace.clone());

    // Only `full` shows the objects the schema types.
    let shapes = match format {
        OutputFormat::Full => {
            crate::commands::shapes(env, &client, &config, METRICS_GROUP, METRICS_VERSION).await
        }
        _ => None,
    };
    let shapes = shapes.as_ref();

    let rows = match resource.as_str() {
        "node" | "nodes" | "no" => {
            top_nodes(&client, name.as_deref(), shapes, span, format).await?
        }
        "pod" | "pods" | "po" => {
            top_pods(
                &client,
                name.as_deref(),
                &namespace,
                all_namespaces,
                shapes,
                span,
                format,
            )
            .await?
        }
        other => anyhow::bail!("unsupported resource '{}' — use 'nodes' or 'pods'", other),
    };

    let result = match rows.as_slice() {
        [single] if name.is_some() => single.clone(),
        _ => Value::list(rows, span),
    };
    Ok(PipelineData::Value(result, None))
}

impl PluginCommand for TopCommand {
    type Plugin = NukePlugin;

    fn name(&self) -> &str {
        "nuke top"
    }

    fn description(&self) -> &str {
        "Display resource usage (CPU/memory) for nodes or pods"
    }

    fn signature(&self) -> Signature {
        cluster_flags(Signature::build("nuke top"))
            .required(
                "resource",
                SyntaxShape::String,
                "Resource type: nodes (no) or pods (po)",
            )
            .optional(
                "name",
                SyntaxShape::String,
                "Resource name (omit to list all)",
            )
            .named(
                "namespace",
                SyntaxShape::String,
                "Namespace to use (pods only)",
                Some('n'),
            )
            .named(
                "output",
                SyntaxShape::String,
                "Output format: compact | wide | full  (default: wide for single, compact for list)",
                Some('o'),
            )
            .switch(
                "all-namespaces",
                "Show pods across all namespaces",
                Some('A'),
            )
            // A list is a table; `nuke top <type> <name>` is a record.
            .input_output_types(vec![
                (Type::Nothing, Type::Table(vec![].into())),
                (Type::Nothing, Type::Record(vec![].into())),
            ])
            .category(Category::Custom("kubernetes".to_string()))
    }

    fn run(
        &self,
        plugin: &NukePlugin,
        engine: &EngineInterface,
        call: &EvaluatedCall,
        _input: PipelineData,
    ) -> Result<PipelineData, LabeledError> {
        let env = KubeEnv::from_engine(engine);
        plugin
            .rt
            .block_on(run_top(plugin, &env, call))
            .map_err(crate::commands::to_labeled)
    }

    #[allow(deprecated)]
    fn get_dynamic_completion(
        &self,
        plugin: &NukePlugin,
        engine: &EngineInterface,
        call: DynamicCompletionCall,
        arg_type: ArgType<'_>,
        _experimental: ExperimentalMarker,
    ) -> Option<Vec<nu_protocol::DynamicSuggestion>> {
        let env = KubeEnv::from_engine(engine);
        match arg_type {
            ArgType::Positional(0) => Some(
                [
                    ("nodes", "Node resource usage"),
                    ("pods", "Pod resource usage"),
                ]
                .into_iter()
                .map(|(value, description)| nu_protocol::DynamicSuggestion {
                    value: value.into(),
                    description: Some(description.into()),
                    ..Default::default()
                })
                .collect(),
            ),
            ArgType::Positional(1) => {
                let resource = positional_str(&call.call, 0)?;
                let namespace = flag_str(&call.call, "namespace");
                let sel = selection(&call.call);
                Some(
                    plugin
                        .rt
                        .block_on(complete_resource_instances(
                            plugin, &env, resource, namespace, &sel,
                        ))
                        .unwrap_or_default(),
                )
            }
            ArgType::Flag(ref name) => complete_common_flag(plugin, &env, &call, name),
            ArgType::Positional(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Percentages are of the node's allocatable; swap is of its swap
    /// capacity, read from the raw Node.
    #[test]
    fn node_percentages_read_the_raw_node() {
        let span = Span::test_data();
        let metrics = json!({"metadata": {"name": "n"},
            "usage": {"cpu": "500m", "memory": "1Gi", "swap": "256Mi"}});
        let node = json!({"metadata": {"name": "n"}, "status": {
            "allocatable": {"cpu": "2", "memory": "4Gi"},
            "nodeInfo": {"swap": {"capacity": 1073741824u64}}}});
        let row = node_row("n", Some(&metrics), Some(&node), span, OutputFormat::Wide);
        let rec = row.as_record().unwrap();
        assert_eq!(rec.get("cpu%"), Some(&Value::float(25.0, span)));
        assert_eq!(rec.get("memory%"), Some(&Value::float(25.0, span)));
        assert_eq!(rec.get("cpu_alloc"), Some(&Value::int(2000, span)));
        assert_eq!(rec.get("swap%"), Some(&Value::float(25.0, span)));
        // A node metrics-server has not reported: usage is nothing.
        let row = node_row("n", None, Some(&node), span, OutputFormat::Compact);
        assert_eq!(
            row.as_record().unwrap().get("cpu"),
            Some(&Value::nothing(span))
        );
    }

    /// A container without a reading does not blank the pod's usage: the
    /// pod is the sum of the containers that reported, as kubectl adds
    /// them, and nothing only when none did.
    #[test]
    fn pod_usage_sums_the_reporting_containers() {
        let span = Span::test_data();
        let usage = |containers: serde_json::Value| {
            let item = json!({"metadata": {"name": "p"}, "containers": containers});
            let row = pod_metrics_to_value(&item, span, OutputFormat::Compact);
            let rec = row.as_record().unwrap();
            (rec.get("cpu").cloned(), rec.get("memory").cloned())
        };
        assert_eq!(
            usage(json!([
                {"name": "a", "usage": {"cpu": "100m", "memory": "10Mi"}},
                {"name": "b"},
                {"name": "c", "usage": {"cpu": "50m", "memory": "5Mi"}}
            ])),
            (
                Some(Value::int(150, span)),
                Some(Value::filesize(15 << 20, span))
            )
        );
        assert_eq!(
            usage(json!([{"name": "a"}])),
            (Some(Value::nothing(span)), Some(Value::nothing(span)))
        );
    }
}
