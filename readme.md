<div align="center">
  <h1>nuke</h1>
  <p><strong>Nu</strong>shell-<strong>K</strong>ub<strong>e</strong>rnetes</p>
  <p><strong>Read-only Kubernetes introspection for Nushell</strong></p>
  <a href="https://asciinema.org/a/Uf3DN3R8BTg2uW19"><img src="https://asciinema.org/a/IQtLxd5nJoZSf0AW.svg" alt="asciicast" width="600"></a>
</div>

---

- [Why?](#why)
- [So what?](#so-what)
- [Installation](#installation)
- [Interface](#interface)
  - [Output modes](#output-modes)
  - [Resource lookup](#resource-lookup)
  - [Label selectors](#label-selectors)
  - [Decorators](#decorators)
  - [Completion](#completion)
  - [Dropped flags](#dropped-flags)
- [Kubeconfig](#kubeconfig)
  - [Authentication](#authentication)
  - [Discovery](#discovery)
- [Commands](#commands)
  - [`nuke api-resources`](#nuke-api-resources)
  - [`nuke api-versions`](#nuke-api-versions)
  - [`nuke config`](#nuke-config)
  - [`nuke config get-clusters`](#nuke-config-get-clusters)
  - [`nuke config get-contexts`](#nuke-config-get-contexts)
  - [`nuke config get-current-namespace`](#nuke-config-get-current-namespace)
  - [`nuke config get-users`](#nuke-config-get-users)
  - [`nuke get`](#nuke-get)
  - [`nuke http-get`](#nuke-http-get)
  - [`nuke rollout status`](#nuke-rollout-status)
  - [`nuke top`](#nuke-top)
- [Recipes](#recipes)
  - [Where is the memory actually going?](#where-is-the-memory-actually-going)
  - [Which images is the cluster running?](#which-images-is-the-cluster-running)
  - [What is actually deployed in a namespace?](#what-is-actually-deployed-in-a-namespace)
  - [Are all my rollouts done?](#are-all-my-rollouts-done)
  - [What just happened?](#what-just-happened)
  - [Anything nuke does not model yet.](#anything-nuke-does-not-model-yet)

---

## Why?

Getting data out of the kubectl cli looks too much like this:
```nu
# does not actually work
kubectl get po --sort-by=.metadata.creationTimestamp
```

I wish I could just `kubectl get po | sort-by created` and leverage the power of nushell. Don't you?

## So what?

Nuke talks directly with the kube-apiserver in pure rust, using [kube](https://crates.io/crates/kube), to retrieve structured objects and typed data, so we can run things like:
```nu
# the pods running on the three most memory-hungry nodes
nuke get po -o wide
| where node in (nuke top no | sort-by memory --reverse | first 3 | get name)
```

- **Nuke does not reimplement all of kubectl.** It covers the read-only commands that benefit the most from structured data.
- **Nuke tries to mimick the kubectl syntax to recreate a familiar environment**. No need to learn a new tool.
- **Nuke uses your kubeconfig**, and nothing else. No kubectl, no additional setup.
- **Nuke tries to adhere to kubectl semantics**, integrating it with richer data.
- **Nuke only reads.** No cluster is mutated and no kubeconfig is rewritten — every command is a `get`.

## Installation

Build from source:
```nu
git clone git@github.com:lassoColombo/nuke.git
cd nuke
cargo build --release

plugin add target/release/nu_plugin_nuke
plugin use nuke

nuke get po   # verify
```

Nothing else is needed: nuke asks the cluster what it serves by itself. See [Discovery](#discovery).

## Interface

Nuke aims to provide a familiar interface so that you don't need to learn a new tool. It exposes a subset of kubectl's read-only commands attempting to retain the original interface.

However nuke is still a nushell plugin that aims to stay idiomatic and ergonomic. For this reason some bashisms have been replaced with a more idiomatic interface, and some flags entirely dropped.

Following, the main conceptual differences you will find from the original kubectl commands

### Output modes

`nuke get`, `nuke top` and `nuke api-resources` take the extra flag `--output` (`-o`), controlling the density of the returned object:

| Mode | What you get |
| --- | --- |
| `compact` | The columns `kubectl get` prints, typed and flat: a count is an `int`, a quantity a `filesize`, a timestamp a `date`, a condition a `bool`, a multi-valued field a `list` of scalars. One line per object. **Default when listing.** |
| `wide` | Everything `compact` has, plus the columns `kubectl get -o wide` adds and the sub-objects behind compact's scalars (a Service's `ports` records, an Endpoints' `subsets`, a selector). **Default for a single object.** |
| `full` | The whole object from the apiserver, typed by the cluster's own schema: every timestamp a `date`, every CPU quantity an `int` of millicores, every memory or storage quantity a `filesize`, all the way down. |

```nu
nuke get po                  # compact table   (list default)
nuke get po -o wide          # + ip / node / nominatedNode / …
nuke get po my-pod           # wide record     (single-object default)
nuke get po my-pod -o full   # the whole object, typed
```

Every row starts with `name`, `namespace` (for a namespaced resource) and ends its compact part with `created`; wide adds `owner`. In between, the columns are kubectl's own, under camelCase names (`Up-to-date` → `upToDate`, `External-IP` → `externalIP`), and come from one of three places:

| Resource | Columns | How |
| --- | --- | --- |
| a built-in (`pods`, `deployments`, `nodes`, …) | kubectl's | nuke's own definitions, one JSONPath per column over the object, checked against the apiserver's printer by the test suite |
| a custom resource | the CRD's `additionalPrinterColumns` | the same JSONPaths the apiserver prints from, read natively, so a list stays a list; a column the CRD computes with a CEL `expression` instead is the apiserver's cell; the CRD is fetched once and cached next to discovery |
| anything else (an aggregated API, a CRD you may not read) | the apiserver's Table columns | each cell parsed: `True`/`False` a `bool`, `<none>` nothing |

Where kubectl falls back from one field to another, so does nuke: an Event's `lastSeen` is its series' last observation, else `lastTimestamp`, else `firstTimestamp`, else the new API's `eventTime`. A CRD's columns are read anew as soon as the apiserver's Table shows they changed. A field is read as the API stores it, never as kubectl prints it: a Service's `port` and `protocol` are lists of the ports' fields (and `ports`, in wide, the records), a PVC's `capacity` a `filesize`, a node's `internalIP` a list. The few cells kubectl computes from several fields with no single source (a pod's `status` and `restarts`, a node's `roles`), or prints as one `kind/name` or `k=v` text from a sub-object (an Event's `object`, a selector), are the apiserver's cells, parsed; the sub-object itself is in wide. A CRD that declares no printer columns shows only the identity columns, exactly as `kubectl get` shows only NAME and AGE for it: the object is still there under `-o full`.

#### Types come from the cluster's schema

The apiserver publishes the OpenAPI schema of everything it serves, custom resources included. Nuke reads the schema of a resource's group-version the first time it is asked for, keeps the fields that are timestamps or quantities next to discovery for the same 6 hours, and types every object with it — the whole of `full`, and whatever a `compact` or `wide` column reaches (a ResourceQuota's `hard` and `used`, a CRD's `string` column over a timestamp):

```nu
nuke get po -n kube-system -o full
| where status.startTime > ((date now) - 1hr)
| each {|p| {name: $p.metadata.name, started: ($p.status.startTime | format date "%H:%M:%S"), requests: $p.spec.containers.0.resources.requests?} }
| first 2
```
```
╭───┬──────────────────────────┬──────────┬──────────────────────╮
│ # │           name           │ started  │       requests       │
├───┼──────────────────────────┼──────────┼──────────────────────┤
│ 0 │ coredns-559f6c778d-2tvcs │ 21:16:43 │ ╭────────┬─────────╮ │
│   │                          │          │ │ cpu    │ 100     │ │
│   │                          │          │ │ memory │ 73.4 MB │ │
│   │                          │          │ ╰────────┴─────────╯ │
│ 1 │ coredns-559f6c778d-bcvbq │ 21:16:43 │ ╭────────┬─────────╮ │
│   │                          │          │ │ cpu    │ 100     │ │
│   │                          │          │ │ memory │ 73.4 MB │ │
│   │                          │          │ ╰────────┴─────────╯ │
╰───┴──────────────────────────┴──────────┴──────────────────────╯
```

- A quantity has no unit in the schema, so its key decides: `cpu` is millicores; `memory`, `storage`, `ephemeral-storage` and `hugepages-*` are a `filesize`, behind a quota's `requests.`/`limits.` prefix too. Any other quantity (a count of `pods`, an extended resource like `nvidia.com/gpu`) stays as the apiserver wrote it.
- Durations stay as they are: no schema marks one.
- Everything else is the JSON's own shape, and so is every object of a cluster that serves no schema for the resource, or one you may not read.
- For the object exactly as the apiserver wrote it — to pipe into `to yaml`, say — use `nuke http-get`.

### Resource lookup

The resource argument is resolved against the discovery cache, so every spelling kubectl accepts works — case-insensitively:

| Form | Example |
| --- | --- |
| short name | `nuke get po` |
| plural | `nuke get pods` |
| singular | `nuke get pod` |
| kind | `nuke get Pod` |
| `name.group` | `nuke get deploy.apps`, `nuke get pods.metrics.k8s.io` |
| `name.version.group` | `nuke get hpa.v1.autoscaling` |
| `version/plural` | `nuke get v1/pods` |
| `group/version/plural` | `nuke get metrics.k8s.io/v1beta1/pods` |
| category | `nuke get all` |

A bare name resolves as kubectl resolves it: a category first, then a plural or singular name in any group, then a short name, then a kind, the core group and then the server's group order deciding within each step. So `apps` on a Rancher cluster is `apps.catalog.cattle.io` even though Argo CD lists `apps` as a short name. When two groups serve the same plural, `name.group` picks the group (at its preferred version); `name.version.group` and the slash forms also reach a non-preferred version.

A category can't return a table: its rows have different shapes, and nushell tables are homogeneous. It returns a **record instead, one field per resource**, which `transpose` turns back into something pipeable:

```nu
nuke get all -n kube-system
| transpose resource rows
| insert count {|r| $r.rows | length }
```

### Label selectors

`-l` is kubectl's, verbatim: the selector string is handed to the apiserver untouched, so server-side filtering stays server-side. Keys and values tab-complete from the objects actually being listed:

```nu
nuke get po -A -l k8s-app=kube-dns --show-owner | select name namespace owner status
```
```
╭───┬──────────────────────────┬─────────────┬───────────────────────────────┬─────────╮
│ # │           name           │  namespace  │             owner             │ status  │
├───┼──────────────────────────┼─────────────┼───────────────────────────────┼─────────┤
│ 0 │ coredns-559f6c778d-jm6s4 │ kube-system │ replicaset/coredns-559f6c778d │ Running │
│ 1 │ coredns-559f6c778d-w8mg7 │ kube-system │ replicaset/coredns-559f6c778d │ Running │
╰───┴──────────────────────────┴─────────────┴───────────────────────────────┴─────────╯
```

`--field-selector` is kubectl's too, and just as verbatim: the apiserver filters on the fields it supports for the resource and refuses the others. Use it where the filter saves the transfer; anything else is a `where` away.

```nu
nuke get po -A --field-selector status.phase=Running,spec.nodeName=node-1
```

### Decorators

Metadata that kubectl only surfaces through `--show-labels` (or a `jsonpath`) gets one flag per field on `nuke get`. Each adds a column to `compact` and `wide` — `full` already carries everything:

| Flag | Adds column |
| --- | --- |
| `--show-labels` | `labels` |
| `--show-annotations` | `annotations` |
| `--show-owner` | `owner` (the controller from `metadata.ownerReferences`) |
| `--show-finalizers` | `finalizers` |
| `--show-managed-fields` | `managed_by` (the list of field managers) |

If the row already has a column by that name, the decorator steps aside.

```nu
nuke get po --show-labels --show-owner
```

### Completion

Everything that can be completed from the kubeconfig or the cluster is:

| Argument | Completes to |
| --- | --- |
| resource | every resource the cluster serves, by the name that reaches it (its plural, else singular, short name or kind), and the categories |
| name | the objects of that resource, in the selected namespace |
| `--namespace` (`-n`) | live namespaces |
| `--labels` (`-l`) | label keys, then values, of the objects being listed |
| `--context` / `--cluster` / `--user` | kubeconfig entries |
| `--output` (`-o`) | `compact`, `wide`, `full` |
| `--group` (`nuke api-resources`) | API groups the cluster serves |

Resource completion is a pure cache read: it never hits the network, however many keystrokes it takes.

### Dropped flags

kubectl carries a whole class of flags whose only job is reshaping text: `-o json|yaml|jsonpath|go-template|custom-columns|name`, `--no-headers`, `--sort-by`.

nuke hands back **typed, structured values**, and shaping the result in nushell is handy enough:
```nu
nuke get po | get name                    # kubectl get po -o name
nuke get po | sort-by created             # kubectl get po --sort-by=.metadata.creationTimestamp
nuke get po -o wide | get node            # kubectl get po -o jsonpath='{.items[*].spec.nodeName}'
nuke http-get /api/v1/namespaces/default/pods/my-pod | to yaml   # kubectl get po my-pod -o yaml
```

## Kubeconfig

Every command that talks to a cluster takes `--context`, `--cluster` and `--user` just like kubectl, and all three tab-complete. With none of them, the current context wins.

Which files those names are read from is resolved per call, from the live environment:

| Variable | Effect |
| --- | --- |
| `KUBECONFIG` | path list of kubeconfigs (`:`-separated on unix), merged left to right — first value wins; a relative path is relative to the shell's current directory and listed files that do not exist are skipped, like kubectl; unset ⇒ `$HOME/.kube/config` |
| `XDG_CACHE_HOME` | where nuke keeps each cluster's discovery (`nuke/discovery`), the printer columns of the CRDs it has read (`nuke/columns`) and the typed fields of the schemas it has read (`nuke/schema`); unset ⇒ `$HOME/.cache` |

Reading the kubeconfig on every call rather than at plugin startup is what keeps `$env.KUBECONFIG = ...` in your shell meaningful — the plugin process outlives the assignment, its own environment does not.

The connection itself is kept for a minute and reused while the same kubeconfig files (by modification time) and the same `--context`/`--cluster`/`--user` are asked for, so a pipeline of commands or a burst of completions shares one TLS session and one run of an `exec` credential plugin.

Structured access to the kubeconfig itself:
```nu
nuke config                               # the merged kubeconfig, credentials masked (--raw to show them)
nuke config get-contexts                  # all the contexts
nuke config get-contexts --current        # the current context
nuke config get-current-namespace         # the current context's default namespace
nuke config get-clusters --current        # the cluster behind the current context
nuke config get-users --context k8s-001   # the user of context k8s-001
```

### Authentication

Nuke authenticates against the apiserver with the credentials defined in your kubeconfig, following kubectl's precedence: client certificates, bearer tokens and token files, and `exec` credential plugins — which is what keeps OIDC and the cloud IAM helpers working.

Exec plugins are spawned with the `PATH` the plugin process was started with, so a credential helper installed *after* the nushell session began may not be found until the plugin is reloaded.

### Discovery

Both resource lookup and completion need to know what the cluster serves. Nuke asks the apiserver's **aggregated discovery** endpoint — two requests for the whole cluster, the same answer kubectl builds its own view from — and keeps the answer in one file per cluster under `$XDG_CACHE_HOME/nuke/discovery` (`~/.cache/nuke/discovery` by default).

- Names resolve the way kubectl resolves them: core group first, then groups in the server's priority order, each at its **preferred version** (`hpa` is `autoscaling/v2`, not `v1`). `nuke api-resources` and `nuke api-versions` list exactly what kubectl lists, and the test suite holds them to kubectl's own output for the captured clusters.
- Commands fetch when the file is missing, older than **6 hours** (kubectl's TTL), or does not know the resource being asked for — so a CRD installed a moment ago resolves at the first try. One fetch per command, never more: what the server answers is final.
- Completions never fetch: they fire per keystroke, so they read the stored file and come up empty until a command has fetched.
- The stored answer is parsed once and kept in memory while the file's mtime holds, so a command costs one `stat`.
- Aggregated discovery needs Kubernetes **1.27 or later**; an older server is refused with a message saying so.

<!-- commands-section:start -->
## Commands

| Command                                                                   | Signature                 | Description                                                                                |
| ------------------------------------------------------------------------- | ------------------------- | ------------------------------------------------------------------------------------------ |
| [`nuke api-resources`](#nuke-api-resources)                               | `nothing -> table`        | Print the supported API resources on the server                                            |
| [`nuke api-versions`](#nuke-api-versions)                                 | `nothing -> list<string>` | Print the supported API versions on the server, in the form group/version                  |
| [`nuke config`](#nuke-config)                                             | `nothing -> record`       | Return the merged kubeconfig as a record, credentials masked unless --raw                  |
| [`nuke config get-clusters`](#nuke-config-get-clusters)                   | `nothing -> table`        | List kubeconfig clusters                                                                   |
| [`nuke config get-contexts`](#nuke-config-get-contexts)                   | `nothing -> table`        | List kubeconfig contexts                                                                   |
| [`nuke config get-current-namespace`](#nuke-config-get-current-namespace) | `nothing -> string`       | Return the default namespace of the current context                                        |
| [`nuke config get-users`](#nuke-config-get-users)                         | `nothing -> table`        | List kubeconfig users                                                                      |
| [`nuke get`](#nuke-get)                                                   | `nothing -> table`        | Get Kubernetes resources                                                                   |
| [`nuke http-get`](#nuke-http-get)                                         | `nothing -> any`          | Perform a raw HTTP GET against the Kubernetes API server (equivalent to kubectl get --raw) |
| [`nuke rollout status`](#nuke-rollout-status)                             | `nothing -> record`       | Show rollout status for a Deployment, DaemonSet, or StatefulSet                            |
| [`nuke top`](#nuke-top)                                                   | `nothing -> table`        | Display resource usage (CPU/memory) for nodes or pods                                      |

### `nuke api-resources`

Print the supported API resources on the server

**Signature:** `nothing -> table` · **Category:** `kubernetes` · **Type:** `plugin`

**Flags**

| Flag              | Type     | Description                                                                                      |
| ----------------- | -------- | ------------------------------------------------------------------------------------------------ |
| `--user`          | `string` | Kubeconfig user to use                                                                           |
| `--context`       | `string` | Kubeconfig context to use                                                                        |
| `--cluster`       | `string` | Kubeconfig cluster to use                                                                        |
| `--group`         | `string` | Limit to a specific API group (e.g. apps, batch)                                                 |
| `--output`, `-o`  | `string` | Output format: compact (default) \| wide \| full                                                 |
| `--verbs`, `-v`   | `string` | Filter to resources that support ALL of the given verbs (comma-separated, e.g. "get,list,watch") |
| `--namespaced`    | `switch` | Show only namespaced resources                                                                   |
| `--no-namespaced` | `switch` | Show only cluster-scoped resources                                                               |

### `nuke api-versions`

Print the supported API versions on the server, in the form group/version

**Signature:** `nothing -> list<string>` · **Category:** `kubernetes` · **Type:** `plugin`

**Flags**

| Flag        | Type     | Description               |
| ----------- | -------- | ------------------------- |
| `--user`    | `string` | Kubeconfig user to use    |
| `--context` | `string` | Kubeconfig context to use |
| `--cluster` | `string` | Kubeconfig cluster to use |

### `nuke config`

Return the merged kubeconfig as a record, credentials masked unless --raw

**Signature:** `nothing -> record` · **Category:** `kubernetes` · **Type:** `plugin`

**Flags**

| Flag    | Type     | Description                                                   |
| ------- | -------- | ------------------------------------------------------------- |
| `--raw` | `switch` | Show credentials and certificate data instead of masking them |

### `nuke config get-clusters`

List kubeconfig clusters

**Signature:** `nothing -> table` · **Category:** `kubernetes` · **Type:** `plugin`

**Flags**

| Flag        | Type     | Description                                                   |
| ----------- | -------- | ------------------------------------------------------------- |
| `--raw`     | `switch` | Show credentials and certificate data instead of masking them |
| `--current` | `switch` | Return cluster of the current context                         |
| `--context` | `string` | Return cluster of a specific context                          |

### `nuke config get-contexts`

List kubeconfig contexts

**Signature:** `nothing -> table` · **Category:** `kubernetes` · **Type:** `plugin`

**Flags**

| Flag        | Type     | Description                     |
| ----------- | -------- | ------------------------------- |
| `--current` | `switch` | Return only the current context |

### `nuke config get-current-namespace`

Return the default namespace of the current context

**Signature:** `nothing -> string` · **Category:** `kubernetes` · **Type:** `plugin`

### `nuke config get-users`

List kubeconfig users

**Signature:** `nothing -> table` · **Category:** `kubernetes` · **Type:** `plugin`

**Flags**

| Flag        | Type     | Description                                                   |
| ----------- | -------- | ------------------------------------------------------------- |
| `--raw`     | `switch` | Show credentials and certificate data instead of masking them |
| `--current` | `switch` | Return user of the current context                            |
| `--context` | `string` | Return user of a specific context                             |

### `nuke get`

Get Kubernetes resources

**Signature:** `nothing -> table` · **Category:** `kubernetes` · **Type:** `plugin`

**Parameters**

| Parameter  | Type     | Description                                                                                                                                                         |
| ---------- | -------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `resource` | `string` | Resource type: name/short-name (pods, po), name.group (deploy.apps), category (all), or fully-qualified group/version/plural (metrics.k8s.io/v1beta1/pods, v1/pods) |
| `name?`    | `string` | Resource name (omit to list all)                                                                                                                                    |

**Flags**

| Flag                     | Type     | Description                                                                                        |
| ------------------------ | -------- | -------------------------------------------------------------------------------------------------- |
| `--user`                 | `string` | Kubeconfig user to use                                                                             |
| `--context`              | `string` | Kubeconfig context to use                                                                          |
| `--cluster`              | `string` | Kubeconfig cluster to use                                                                          |
| `--namespace`, `-n`      | `string` | Namespace to use                                                                                   |
| `--output`, `-o`         | `string` | Output format: compact \| wide \| full (default: compact for lists, wide for single)               |
| `--all-namespaces`, `-A` | `switch` | List resources across all namespaces                                                               |
| `--labels`, `-l`         | `string` | Label selector: comma-separated key=value pairs (e.g. app=web,tier=frontend)                       |
| `--field-selector`       | `string` | Field selector: comma-separated field=value pairs (e.g. status.phase=Running,spec.nodeName=node-1) |
| `--show-labels`          | `switch` | Show labels as a column                                                                            |
| `--show-annotations`     | `switch` | Show annotations as a column                                                                       |
| `--show-owner`           | `switch` | Show controller owner as a column                                                                  |
| `--show-finalizers`      | `switch` | Show finalizers as a column                                                                        |
| `--show-managed-fields`  | `switch` | Show managed-fields managers as a column                                                           |

### `nuke http-get`

Perform a raw HTTP GET against the Kubernetes API server (equivalent to kubectl get --raw)

**Signature:** `nothing -> any` · **Category:** `kubernetes` · **Type:** `plugin`

**Parameters**

| Parameter | Type     | Description                                     |
| --------- | -------- | ----------------------------------------------- |
| `path`    | `string` | API server path, e.g. /api/v1/nodes or /metrics |

**Flags**

| Flag              | Type     | Description                                                                                        |
| ----------------- | -------- | -------------------------------------------------------------------------------------------------- |
| `--user`          | `string` | Kubeconfig user to use                                                                             |
| `--context`       | `string` | Kubeconfig context to use                                                                          |
| `--cluster`       | `string` | Kubeconfig cluster to use                                                                          |
| `--headers`, `-H` | `record` | Request headers as a record, e.g. {Accept: "application/json"}                                     |
| `--params`, `-P`  | `record` | Query parameters as a record; values can be strings or lists, e.g. {a: ["one", "two"], b: "three"} |
| `--raw`, `-r`     | `switch` | Return the response body as a plain string instead of parsing JSON                                 |

### `nuke rollout status`

Show rollout status for a Deployment, DaemonSet, or StatefulSet

**Signature:** `nothing -> record` · **Category:** `kubernetes` · **Type:** `plugin`

**Parameters**

| Parameter  | Type     | Description                                        |
| ---------- | -------- | -------------------------------------------------- |
| `resource` | `string` | Resource type (deployment, daemonset, statefulset) |
| `name`     | `string` | Resource name                                      |

**Flags**

| Flag                | Type     | Description               |
| ------------------- | -------- | ------------------------- |
| `--user`            | `string` | Kubeconfig user to use    |
| `--context`         | `string` | Kubeconfig context to use |
| `--cluster`         | `string` | Kubeconfig cluster to use |
| `--namespace`, `-n` | `string` | Namespace to use          |

### `nuke top`

Display resource usage (CPU/memory) for nodes or pods

**Signature:** `nothing -> table` · **Category:** `kubernetes` · **Type:** `plugin`

**Parameters**

| Parameter  | Type     | Description                            |
| ---------- | -------- | -------------------------------------- |
| `resource` | `string` | Resource type: nodes (no) or pods (po) |
| `name?`    | `string` | Resource name (omit to list all)       |

**Flags**

| Flag                     | Type     | Description                                                                         |
| ------------------------ | -------- | ----------------------------------------------------------------------------------- |
| `--user`                 | `string` | Kubeconfig user to use                                                              |
| `--context`              | `string` | Kubeconfig context to use                                                           |
| `--cluster`              | `string` | Kubeconfig cluster to use                                                           |
| `--namespace`, `-n`      | `string` | Namespace to use (pods only)                                                        |
| `--output`, `-o`         | `string` | Output format: compact \| wide \| full (default: wide for single, compact for list) |
| `--all-namespaces`, `-A` | `switch` | Show pods across all namespaces                                                     |
<!-- commands-section:end -->

## Recipes

#### Where is the memory actually going?

Requested versus live usage, per pod — filesizes are filesizes, so they subtract.

```nu
nuke get po -A -o wide
| insert requested {|p| $p.containers | get requests?.memory? | compact | append 0B | math sum }
| join (nuke top po -A | select name memory) name
| insert unused {|p| $p.requested - $p.memory }
| sort-by unused --reverse
| select name namespace requested memory unused
| first 5
```
```
╭───┬────────────────────────────────────┬─────────────┬───────────┬─────────┬──────────╮
│ # │                name                │  namespace  │ requested │ memory  │  unused  │
├───┼────────────────────────────────────┼─────────────┼───────────┼─────────┼──────────┤
│ 0 │ metrics-server-68675c76b5-bt5lt    │ kube-system │  209.7 MB │ 24.3 MB │ 185.3 MB │
│ 1 │ etcd-kind-my-cluster-control-plane │ kube-system │  104.8 MB │ 49.3 MB │  55.5 MB │
│ 2 │ coredns-559f6c778d-jm6s4           │ kube-system │   73.4 MB │ 20.2 MB │  53.1 MB │
│ 3 │ coredns-559f6c778d-w8mg7           │ kube-system │   73.4 MB │ 20.9 MB │  52.4 MB │
│ 4 │ kindnet-ssmf8                      │ kube-system │   52.4 MB │ 18.6 MB │  33.7 MB │
╰───┴────────────────────────────────────┴─────────────┴───────────┴─────────┴──────────╯
```

#### Which images is the cluster running?

```nu
nuke get po -A -o wide
| get containers
| flatten
| get image
| uniq --count
| sort-by count --reverse
```
```
╭───┬─────────────────────────────────────────────────────────────┬───────╮
│ # │                            value                            │ count │
├───┼─────────────────────────────────────────────────────────────┼───────┤
│ 0 │ registry.k8s.io/coredns/coredns:v1.14.6                     │     2 │
│ 1 │ docker.io/kindest/local-path-provisioner:v20260820-69b56db7 │     1 │
│ 2 │ registry.k8s.io/metrics-server/metrics-server:v0.8.0        │     1 │
│ 3 │ registry.k8s.io/kube-scheduler:v1.37.0                      │     1 │
│ 4 │ registry.k8s.io/kube-proxy:v1.37.0                          │     1 │
│ 5 │ registry.k8s.io/kube-controller-manager:v1.37.0             │     1 │
│ 6 │ registry.k8s.io/kube-apiserver:v1.37.0                      │     1 │
│ 7 │ docker.io/kindest/kindnetd:v20260820-69b56db7               │     1 │
│ 8 │ registry.k8s.io/etcd:3.7.0-0                                │     1 │
╰───┴─────────────────────────────────────────────────────────────┴───────╯
```

#### What is actually deployed in a namespace?

`all` is a category: one API call per resource in it, returned as a record you can walk.

```nu
nuke get all -n kube-system
| transpose resource rows
| insert count {|r| $r.rows | length }
| reject rows
| where count > 0
```
```
╭───┬─────────────┬───────╮
│ # │  resource   │ count │
├───┼─────────────┼───────┤
│ 0 │ pods        │     9 │
│ 1 │ services    │     2 │
│ 2 │ daemonsets  │     2 │
│ 3 │ deployments │     2 │
│ 4 │ replicasets │     2 │
╰───┴─────────────┴───────╯
```

#### Are all my rollouts done?

`rollout status` is a one-shot read, never a wait, which makes it safe to fan out. `failed` is the Deployment past its progress deadline that kubectl reports as an error.

```nu
nuke get deploy -A
| each {|d| nuke rollout status deployment $d.name -n $d.namespace }
| select name namespace done failed ready desired
```
```
╭───┬────────────────────────┬────────────────────┬──────┬────────┬───────┬─────────╮
│ # │          name          │     namespace      │ done │ failed │ ready │ desired │
├───┼────────────────────────┼────────────────────┼──────┼────────┼───────┼─────────┤
│ 0 │ coredns                │ kube-system        │ true │ false  │     2 │       2 │
│ 1 │ metrics-server         │ kube-system        │ true │ false  │     1 │       1 │
│ 2 │ local-path-provisioner │ local-path-storage │ true │ false  │     1 │       1 │
╰───┴────────────────────────┴────────────────────┴──────┴────────┴───────┴─────────╯
```

#### What just happened?

`created` is a real datetime, so the usual date arithmetic applies.

```nu
nuke get ev -A
| where created > ((date now) - 1hr)
| sort-by created --reverse
| select created type reason object
| first 5
```
```
╭───┬────────────────┬────────┬───────────────────┬─────────────────────────────────────╮
│ # │    created     │  type  │      reason       │               object                │
├───┼────────────────┼────────┼───────────────────┼─────────────────────────────────────┤
│ 0 │ 28 minutes ago │ Normal │ Started           │ pod/metrics-server-68675c76b5-bt5lt │
│ 1 │ 28 minutes ago │ Normal │ Created           │ pod/metrics-server-68675c76b5-bt5lt │
│ 2 │ 28 minutes ago │ Normal │ Pulled            │ pod/metrics-server-68675c76b5-bt5lt │
│ 3 │ 28 minutes ago │ Normal │ Pulling           │ pod/metrics-server-68675c76b5-bt5lt │
│ 4 │ 28 minutes ago │ Normal │ ScalingReplicaSet │ deployment/metrics-server           │
╰───┴────────────────┴────────┴───────────────────┴─────────────────────────────────────╯
```

#### Anything nuke does not model yet.

`http-get` is an authenticated GET against the apiserver — JSON comes back parsed, `--raw` comes back as a string.

```nu
nuke http-get /metrics --raw
| lines
| where ($it | str starts-with "etcd_request_duration_seconds_count")
| first 3
```
```
╭───┬───────────────────────────────────────────────────────────────────────────────────────────╮
│ 0 │ etcd_request_duration_seconds_count{group="",operation="create",resource="configmaps"} 13 │
│ 1 │ etcd_request_duration_seconds_count{group="",operation="create",resource="endpoints"} 3   │
│ 2 │ etcd_request_duration_seconds_count{group="",operation="create",resource="events"} 52     │
╰───┴───────────────────────────────────────────────────────────────────────────────────────────╯
```

```nu
# query parameters and headers are records
nuke http-get /api/v1/namespaces/kube-system/pods -P {
    labelSelector: 'k8s-app in (kube-dns, metrics-server)'
}

nuke http-get /apis -H {
    Accept: "application/json;v=v2;g=apidiscovery.k8s.io;as=APIGroupDiscoveryList"
}
```
