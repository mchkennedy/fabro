//! The display graph of a run, read off what Petri admitted.
//!
//! Petri's lowered graph carries the frontend's metadata on every node
//! (`meta`: `label`, `kind`, `edges`, `synthetic`, see the Fabro handoff's
//! "Identities a host can rely on") and the run's goal and workflow name as
//! graph params. [`run_graph`] reduces that to the [`RunGraph`] the read side
//! stores on the run spec: one node per stage the workflow declares, each
//! with its label and handler kind, and one edge per routing arm as written.
//!
//! Lowering artifacts are left out: the goal check before `exit`, the
//! synthetic fan-in before a plain join, and a duplicate branch target's
//! extra delegate. A parallel branch target stays a stage of the graph: in
//! the parent graph it is the branch delegate (`kind = parallel.branch`,
//! `synthetic: true`, `branch = {fork, target}`), so its own kind is read
//! from the child graph the branch runs, where the target keeps its
//! metadata, and the parallel node's edge to it is the delegate's `branch`.
//!
//! [`render_admitted_dot`] draws the same stages as Graphviz DOT for the run
//! page, with every imported subworkflow folded into one node unless the
//! viewer expanded it (see [`ExpandSelection`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::str::FromStr;

use fabro_types::{RunGraph, RunGraphEdge, RunGraphNode, StageHandler};
use petri_runtime::ir::Graph;
use serde_json::Value;

use crate::check::Admitted;

/// The graph param the Attractor lowering stores the workflow's name under.
const WORKFLOW_PARAM: &str = "attractor.workflow";
/// The graph param the run's goal is stored under.
const GOAL_PARAM: &str = "goal";

/// The display graph of the admitted workflow.
#[must_use]
pub fn run_graph(admitted: &Admitted) -> RunGraph {
    let root = &admitted.graph;
    let mut graph = RunGraph::new(param_text(root, WORKFLOW_PARAM));
    graph.goal = param_text(root, GOAL_PARAM).to_string();
    let declared = DeclaredGraph::of(admitted);
    for stage in declared.stages {
        graph.nodes.insert(stage.id, RunGraphNode {
            label: stage.label,
            kind:  stage.kind,
        });
    }
    graph.edges = declared
        .edges
        .into_iter()
        .map(|edge| RunGraphEdge {
            from: edge.from,
            to:   edge.to,
        })
        .collect();
    // The routing arms are keyed by engine edge id in the metadata; order
    // them by the nodes they join so the graph reads the same on every
    // build.
    graph
        .edges
        .sort_by(|left, right| (&left.from, &left.to).cmp(&(&right.from, &right.to)));
    graph
}

/// A stage the workflow declares, with what the frontend's metadata says
/// about it.
struct DeclaredStage {
    id:      String,
    label:   String,
    shape:   Option<String>,
    kind:    StageHandler,
    classes: Vec<String>,
}

/// A routing arm as written, between two declared stages.
struct DeclaredEdge {
    from:      String,
    to:        String,
    label:     Option<String>,
    condition: Option<String>,
}

/// The stages and edges of an admitted workflow, lowering artifacts left
/// out, in the order the admitted graph holds them.
struct DeclaredGraph {
    stages: Vec<DeclaredStage>,
    edges:  Vec<DeclaredEdge>,
}

impl DeclaredGraph {
    fn of(admitted: &Admitted) -> Self {
        let mut stages = Vec::new();
        let mut edges = Vec::new();
        for node in &admitted.graph.body.nodes {
            let meta = &node.meta;
            let name = node.name.as_str();
            let (kind, child_meta) = if is_synthetic(meta) {
                // A branch delegate stands for the parallel node's edge to
                // its target, and for the target itself when it is named
                // after it; any other synthetic node is a lowering artifact.
                let Some((fork, target)) = branch_of(meta) else {
                    continue;
                };
                edges.push(DeclaredEdge {
                    from:      fork.to_string(),
                    to:        target.to_string(),
                    label:     None,
                    condition: None,
                });
                if target != name {
                    continue;
                }
                let child_meta = admitted
                    .children
                    .iter()
                    .flat_map(|child| &child.body.nodes)
                    .find(|candidate| candidate.name == target && !is_synthetic(&candidate.meta))
                    .map(|candidate| &candidate.meta);
                (child_meta.map_or(StageHandler::Agent, kind_of), child_meta)
            } else {
                (kind_of(meta), None)
            };
            let label = meta_text(meta, "label").unwrap_or(name);
            let shape = meta_text(meta, "shape")
                .or_else(|| child_meta.and_then(|meta| meta_text(meta, "shape")));
            let classes = meta
                .get("classes")
                .and_then(Value::as_array)
                .map(|classes| {
                    classes
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            stages.push(DeclaredStage {
                id: name.to_string(),
                label: label.to_string(),
                shape: shape.map(str::to_string),
                kind,
                classes,
            });
            if let Some(arms) = meta.get("edges").and_then(Value::as_object) {
                for entry in arms.values() {
                    if let Some(to) = entry.get("to").and_then(Value::as_str) {
                        edges.push(DeclaredEdge {
                            from:      name.to_string(),
                            to:        to.to_string(),
                            label:     meta_text(entry, "label").map(str::to_string),
                            condition: meta_text(entry, "condition").map(str::to_string),
                        });
                    }
                }
            }
        }
        Self { stages, edges }
    }
}

fn param_text<'a>(graph: &'a Graph, name: &str) -> &'a str {
    graph
        .params
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// A non-empty string field of a metadata object.
fn meta_text<'a>(meta: &'a Value, field: &str) -> Option<&'a str> {
    meta.get(field)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn is_synthetic(meta: &Value) -> bool {
    meta.get("synthetic").and_then(Value::as_bool) == Some(true)
}

/// The parallel node and the target a branch delegate stands for.
fn branch_of(meta: &Value) -> Option<(&str, &str)> {
    let branch = meta.get("branch")?;
    Some((
        branch.get("fork")?.as_str()?,
        branch.get("target")?.as_str()?,
    ))
}

/// The node's handler kind from its `meta.kind`: the Attractor names are the
/// stage handler names, and anything else runs as an agent, as Fabro's
/// handler resolution has it.
fn kind_of(meta: &Value) -> StageHandler {
    let kind = meta.get("kind").and_then(Value::as_str);
    kind.and_then(|kind| StageHandler::from_str(kind).ok())
        .unwrap_or_else(|| StageHandler::from_handler_type(kind))
}

/// Which imported subworkflows a graph render shows expanded, as the
/// `?expand=` query of `GET /runs/{id}/graph` names them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ExpandSelection {
    /// Every subworkflow collapsed, the default.
    #[default]
    None,
    /// The subworkflows at these node-ID prefixes, and every subworkflow
    /// that contains one of them.
    Prefixes(BTreeSet<String>),
    /// Every subworkflow expanded.
    All,
}

impl ExpandSelection {
    /// The selection an `?expand=` value names: omitted or blank is
    /// [`ExpandSelection::None`], `all` is [`ExpandSelection::All`], and
    /// anything else a comma-separated list of prefixes, blanks ignored.
    #[must_use]
    pub fn parse(raw: Option<&str>) -> Self {
        let prefixes = raw
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|prefix| !prefix.is_empty())
            .collect::<Vec<_>>();
        if prefixes.is_empty() {
            Self::None
        } else if prefixes
            .iter()
            .any(|prefix| prefix.eq_ignore_ascii_case("all"))
        {
            Self::All
        } else {
            Self::Prefixes(prefixes.into_iter().map(str::to_string).collect())
        }
    }

    /// Whether the subworkflow at `group` is expanded: named itself, or the
    /// ancestor of a named prefix, since a nested subworkflow is only
    /// visible inside an expanded parent.
    fn expands(&self, group: &str) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Prefixes(prefixes) => prefixes.iter().any(|prefix| {
                prefix == group
                    || prefix
                        .strip_prefix(group)
                        .is_some_and(|rest| rest.starts_with('.'))
            }),
        }
    }
}

/// The longest label a node shows in a synthesized graph; a longer one (a
/// human gate's question, say) is cut at a word and kept whole in the
/// tooltip.
const MAX_NODE_LABEL_CHARS: usize = 40;

/// The run's graph as Graphviz DOT, with imported subworkflows collapsed or
/// expanded as `expanded` selects.
///
/// An import splices the imported workflow's stages in under the
/// placeholder's id as a prefix (`implement.checks.verify`), so the
/// subworkflows are read off the dotted stage ids: a prefix is a subworkflow
/// when no stage has that exact id (a hand-written quoted dotted id is a
/// stage, not a group) and it holds at least two items, so a single-stage
/// import such as `implement.setup.setup` stays one stage of its parent.
///
/// A collapsed subworkflow is one node with the prefix as its id (class
/// `subworkflow collapsed`) that every edge into or out of its stages is
/// rewired to; an expanded one is a cluster (`cluster_<prefix>`, class
/// `subworkflow expanded`) holding its stages and its own subworkflows. A
/// workflow without subworkflows renders as `root_source` unchanged, when
/// there is one. The direction is `root_source`'s `rankdir`, `LR` when it
/// names none.
#[must_use]
pub fn render_admitted_dot(
    admitted: &Admitted,
    root_source: Option<&str>,
    expanded: &ExpandSelection,
) -> String {
    let declared = DeclaredGraph::of(admitted);
    let groups = namespace_groups(declared.stages.iter().map(|stage| stage.id.as_str()));
    if let Some(source) = root_source.filter(|_| groups.is_empty()) {
        return source.to_string();
    }
    let rankdir = root_source.and_then(rankdir_of).unwrap_or("LR");
    let name = param_text(&admitted.graph, WORKFLOW_PARAM);
    DotWriter {
        declared: &declared,
        groups: &groups,
        expanded,
    }
    .write(if name.is_empty() { "workflow" } else { name }, rankdir)
}

/// The subworkflow prefixes among `ids`: every proper dotted prefix that is
/// no stage's id, less the ones holding a single item (a stage or a nested
/// subworkflow), which fold into their parent.
fn namespace_groups<'a>(ids: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    let ids = ids.into_iter().collect::<BTreeSet<_>>();
    let mut groups = ids
        .iter()
        .flat_map(|id| proper_prefixes(id))
        .filter(|prefix| !ids.contains(prefix))
        .map(str::to_string)
        .collect::<BTreeSet<_>>();
    loop {
        let mut members = groups
            .iter()
            .map(|group| (group.as_str(), 0_usize))
            .collect::<BTreeMap<_, _>>();
        for item in ids.iter().copied().chain(groups.iter().map(String::as_str)) {
            if let Some(parent) = parent_group(item, &groups) {
                *members.entry(parent).or_default() += 1;
            }
        }
        let single = members
            .into_iter()
            .filter(|(_, count)| *count < 2)
            .map(|(group, _)| group.to_string())
            .collect::<Vec<_>>();
        if single.is_empty() {
            return groups;
        }
        for group in single {
            groups.remove(&group);
        }
    }
}

/// `a` and `a.b` for `a.b.c`, shortest first; empty segments yield no
/// prefix.
fn proper_prefixes(id: &str) -> impl Iterator<Item = &str> {
    id.match_indices('.')
        .map(|(index, _)| &id[..index])
        .filter(|prefix| !prefix.is_empty() && !prefix.ends_with('.'))
}

/// The innermost subworkflow holding `item`.
fn parent_group<'a>(item: &str, groups: &'a BTreeSet<String>) -> Option<&'a str> {
    proper_prefixes(item)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .find_map(|prefix| groups.get(prefix))
        .map(String::as_str)
}

/// The subworkflows holding `item`, outermost first.
fn ancestor_groups<'a>(item: &str, groups: &'a BTreeSet<String>) -> Vec<&'a str> {
    proper_prefixes(item)
        .filter_map(|prefix| groups.get(prefix))
        .map(String::as_str)
        .collect()
}

/// The `rankdir` a DOT source sets, if any.
fn rankdir_of(source: &str) -> Option<&str> {
    let (_, rest) = source.split_once("rankdir")?;
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let end = rest
        .find(|ch: char| !ch.is_ascii_alphabetic())
        .unwrap_or(rest.len());
    let direction = &rest[..end];
    ["LR", "TB", "BT", "RL"]
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(direction))
}

/// What sits in a container of the synthesized graph.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Item<'a> {
    /// A stage, by index into the declared stages.
    Stage(usize),
    /// A collapsed subworkflow.
    Collapsed(&'a str),
    /// An expanded subworkflow, drawn as a cluster.
    Cluster(&'a str),
}

struct DotWriter<'a> {
    declared: &'a DeclaredGraph,
    groups:   &'a BTreeSet<String>,
    expanded: &'a ExpandSelection,
}

impl<'a> DotWriter<'a> {
    fn write(&self, name: &str, rankdir: &str) -> String {
        let by_id = self
            .declared
            .stages
            .iter()
            .enumerate()
            .map(|(index, stage)| (stage.id.as_str(), index))
            .collect::<BTreeMap<_, _>>();
        // The visible node every stage is drawn as, and what each container
        // holds, in the order the stages first reach it.
        let mut visible = Vec::with_capacity(self.declared.stages.len());
        let mut contents = BTreeMap::<Option<&str>, Vec<Item<'a>>>::new();
        let mut place = |container: Option<&'a str>, item: Item<'a>| {
            let items = contents.entry(container).or_default();
            if !items.contains(&item) {
                items.push(item);
            }
        };
        for (index, stage) in self.declared.stages.iter().enumerate() {
            let mut container = None;
            let mut node = stage.id.as_str();
            let mut item = Item::Stage(index);
            for group in ancestor_groups(&stage.id, self.groups) {
                if self.expanded.expands(group) {
                    place(container, Item::Cluster(group));
                    container = Some(group);
                } else {
                    node = group;
                    item = Item::Collapsed(group);
                    break;
                }
            }
            place(container, item);
            visible.push(node);
        }

        let mut dot = String::new();
        let _ = writeln!(dot, "digraph {} {{", quote(name));
        let _ = writeln!(dot, "    rankdir={rankdir}");
        self.write_items(&mut dot, &contents, None, 1);
        for edge in self.visible_edges(&by_id, &visible) {
            let _ = write!(dot, "    {} -> {}", quote(edge.from), quote(edge.to));
            let mut attrs = Vec::new();
            if let Some(label) = edge.label {
                attrs.push(format!("label={}", quote(label)));
            }
            if let Some(condition) = edge.condition {
                attrs.push(format!("tooltip={}", quote(condition)));
            }
            if !attrs.is_empty() {
                let _ = write!(dot, " [{}]", attrs.join(", "));
            }
            dot.push('\n');
        }
        dot.push_str("}\n");
        dot
    }

    fn write_items(
        &self,
        dot: &mut String,
        contents: &BTreeMap<Option<&str>, Vec<Item<'a>>>,
        container: Option<&'a str>,
        depth: usize,
    ) {
        let indent = "    ".repeat(depth);
        for item in contents.get(&container).into_iter().flatten() {
            match *item {
                Item::Stage(index) => {
                    let stage = &self.declared.stages[index];
                    let _ = writeln!(dot, "{indent}{}", self.stage_node(stage));
                }
                Item::Collapsed(group) => {
                    let count = self
                        .declared
                        .stages
                        .iter()
                        .filter(|stage| is_within(&stage.id, group))
                        .count();
                    let _ = writeln!(
                        dot,
                        "{indent}{} [label={}, class=\"subworkflow collapsed\", shape=folder, style=filled, fillcolor=\"#357f9e1f\", penwidth=1.5, tooltip={}]",
                        quote(group),
                        quote(&segment_label(group)),
                        quote(&format!("{count} stages")),
                    );
                }
                Item::Cluster(group) => {
                    let _ = writeln!(
                        dot,
                        "{indent}subgraph {} {{",
                        quote(&self.cluster_name(group))
                    );
                    let inner = "    ".repeat(depth + 1);
                    let _ = writeln!(dot, "{inner}id={}", quote(&format!("cluster_{group}")));
                    let _ = writeln!(dot, "{inner}class=\"subworkflow expanded\"");
                    let _ = writeln!(dot, "{inner}label={}", quote(&segment_label(group)));
                    let _ = writeln!(dot, "{inner}style=\"rounded,dashed\"");
                    let _ = writeln!(dot, "{inner}color=\"#357f9e\"");
                    let _ = writeln!(dot, "{inner}fontname=\"Helvetica\"");
                    let _ = writeln!(dot, "{inner}fontcolor=\"#357f9e\"");
                    self.write_items(dot, contents, Some(group), depth + 1);
                    let _ = writeln!(dot, "{indent}}}");
                }
            }
        }
    }

    /// The Graphviz name of the cluster for `group`: `cluster_` and the
    /// sanitized prefix, numbered when an earlier group sanitizes to the
    /// same name, since Graphviz merges clusters that share one.
    fn cluster_name(&self, group: &str) -> String {
        let sanitized = sanitize(group);
        let twins = self
            .groups
            .iter()
            .take_while(|other| other.as_str() < group)
            .filter(|other| sanitize(other) == sanitized)
            .count();
        if twins == 0 {
            format!("cluster_{sanitized}")
        } else {
            format!("cluster_{sanitized}__{twins}")
        }
    }

    fn stage_node(&self, stage: &DeclaredStage) -> String {
        // An unlabelled stage is labelled with its whole id, which repeats
        // the subworkflow it is drawn in.
        let full = if stage.label == stage.id && parent_group(&stage.id, self.groups).is_some() {
            segment_label(&stage.id)
        } else {
            stage.label.clone()
        };
        let shown = truncate_label(&full);
        let mut attrs = vec![format!("label={}", quote(&shown))];
        if let Some(shape) = &stage.shape {
            attrs.push(format!("shape={}", quote(shape)));
        }
        if !stage.classes.is_empty() {
            attrs.push(format!("class={}", quote(&stage.classes.join(" "))));
        }
        if shown != full {
            attrs.push(format!("tooltip={}", quote(&full)));
        }
        format!("{} [{}]", quote(&stage.id), attrs.join(", "))
    }

    /// The edges between visible nodes: every routing arm with its ends
    /// moved to the visible nodes standing for them. An arm folded into a
    /// collapsed subworkflow at both ends is dropped, and the arms a
    /// rewiring merges become one edge, labelled only when they agree.
    fn visible_edges(
        &self,
        by_id: &BTreeMap<&str, usize>,
        visible: &[&'a str],
    ) -> Vec<VisibleEdge<'a>> {
        let mut merged = BTreeMap::<(&str, &str), (bool, Vec<VisibleEdge<'a>>)>::new();
        for edge in &self.declared.edges {
            let (Some(&from), Some(&to)) =
                (by_id.get(edge.from.as_str()), by_id.get(edge.to.as_str()))
            else {
                continue;
            };
            let (from, to) = (visible[from], visible[to]);
            let rewired = from != edge.from || to != edge.to;
            if rewired && from == to {
                continue;
            }
            let entry = merged.entry((from, to)).or_default();
            entry.0 |= rewired;
            let candidate = VisibleEdge {
                from,
                to,
                label: edge.label.as_deref(),
                condition: edge.condition.as_deref(),
            };
            if !entry.1.contains(&candidate) {
                entry.1.push(candidate);
            }
        }
        let mut edges = Vec::new();
        for ((from, to), (rewired, arms)) in merged {
            if rewired {
                let first = arms[0];
                let agree = arms.iter().all(|arm| arm.label == first.label);
                edges.push(VisibleEdge {
                    from,
                    to,
                    label: if agree { first.label } else { None },
                    condition: None,
                });
            } else {
                edges.extend(arms);
            }
        }
        edges
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct VisibleEdge<'a> {
    from:      &'a str,
    to:        &'a str,
    label:     Option<&'a str>,
    condition: Option<&'a str>,
}

/// Whether `id` lies inside the subworkflow at `group`.
fn is_within(id: &str, group: &str) -> bool {
    id.strip_prefix(group)
        .is_some_and(|rest| rest.starts_with('.'))
}

/// The last dotted segment of `id` as a label: `gaps review` for
/// `architecture.gaps_review`.
fn segment_label(id: &str) -> String {
    id.rsplit('.').next().unwrap_or(id).replace(['_', '-'], " ")
}

/// `group` with every character outside `[A-Za-z0-9]` made `_`.
fn sanitize(group: &str) -> String {
    group
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect()
}

/// `label` cut to [`MAX_NODE_LABEL_CHARS`] at a word, with an ellipsis.
fn truncate_label(label: &str) -> String {
    let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
    if label.chars().count() <= MAX_NODE_LABEL_CHARS {
        return label;
    }
    let cut = label
        .char_indices()
        .nth(MAX_NODE_LABEL_CHARS - 1)
        .map_or(label.len(), |(index, _)| index);
    let head = &label[..cut];
    let head = head
        .rfind(' ')
        .filter(|space| *space > cut / 2)
        .map_or(head, |space| &head[..space]);
    format!("{}…", head.trim_end_matches([' ', ',', ';', ':', '.']))
}

/// `text` as a quoted DOT string.
fn quote(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for ch in text.chars() {
        match ch {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => {}
            _ => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::check::{self, Bundle, CheckRequest};

    fn admit(files: &[(&str, &str)]) -> Admitted {
        let request = CheckRequest {
            bundle: Bundle {
                files:        files
                    .iter()
                    .map(|(path, text)| ((*path).to_string(), (*text).to_string()))
                    .collect::<BTreeMap<_, _>>(),
                entrypoint:   "workflow.fabro".to_string(),
                project_toml: None,
            },
            ..CheckRequest::default()
        };
        check::check(&request).unwrap_or_else(|err| panic!("the workflow should admit: {err:?}"))
    }

    fn kinds(graph: &RunGraph) -> Vec<(&str, StageHandler)> {
        graph
            .nodes
            .iter()
            .map(|(id, node)| (id.as_str(), node.kind))
            .collect()
    }

    fn edges(graph: &RunGraph) -> Vec<(&str, &str)> {
        graph
            .edges
            .iter()
            .map(|edge| (edge.from.as_str(), edge.to.as_str()))
            .collect()
    }

    #[test]
    fn a_linear_workflow_keeps_its_name_goal_stages_and_edges() {
        let admitted = admit(&[(
            "workflow.fabro",
            r#"digraph Ship {
                graph [goal="Ship the feature"]
                start [shape=Mdiamond, label="Start"]
                plan [label="Plan rollout", prompt="Plan"]
                deploy [shape=parallelogram, script="make deploy"]
                gate [shape=hexagon, label="Ship?"]
                exit [shape=Msquare]
                start -> plan -> deploy -> gate
                gate -> exit [label="[Y] Yes"]
                gate -> plan [label="[N] No"]
            }"#,
        )]);

        let graph = run_graph(&admitted);

        assert_eq!(graph.name, "Ship");
        assert_eq!(graph.goal(), "Ship the feature");
        assert_eq!(kinds(&graph), vec![
            ("deploy", StageHandler::Command),
            ("exit", StageHandler::Exit),
            ("gate", StageHandler::Human),
            ("plan", StageHandler::Agent),
            ("start", StageHandler::Start),
        ]);
        assert_eq!(graph.node("plan").unwrap().label, "Plan rollout");
        assert_eq!(graph.node("deploy").unwrap().label, "deploy");
        assert_eq!(edges(&graph), vec![
            ("deploy", "gate"),
            ("gate", "exit"),
            ("gate", "plan"),
            ("plan", "deploy"),
            ("start", "plan"),
        ]);
        assert!(graph.is_boundary("start"));
        assert!(graph.is_boundary("exit"));
    }

    #[test]
    fn lowering_artifacts_are_left_out_and_branch_targets_keep_their_kind() {
        let admitted = admit(&[(
            "workflow.fabro",
            r#"digraph Parallel {
                graph [goal="Fan out"]
                start [shape=Mdiamond]
                fan_out [shape=component]
                lint [shape=parallelogram, script="make lint"]
                test [prompt="Run the tests", goal_gate=true, retry_target="lint"]
                join [shape=tripleoctagon]
                exit [shape=Msquare]
                start -> fan_out
                fan_out -> lint
                fan_out -> test
                lint -> join
                test -> join
                join -> exit
            }"#,
        )]);

        let graph = run_graph(&admitted);

        assert_eq!(kinds(&graph), vec![
            ("exit", StageHandler::Exit),
            ("fan_out", StageHandler::Parallel),
            ("join", StageHandler::ParallelFanIn),
            ("lint", StageHandler::Command),
            ("start", StageHandler::Start),
            ("test", StageHandler::Agent),
        ]);
        assert_eq!(edges(&graph), vec![
            ("fan_out", "lint"),
            ("fan_out", "test"),
            ("join", "exit"),
            ("lint", "join"),
            ("start", "fan_out"),
            ("test", "join"),
        ]);
    }

    const DELIVER_ROOT: &str = r#"digraph Deliver {
        graph [goal="Ship", rankdir=TB]
        start [shape=Mdiamond]
        spec [import="lib/spec.fabro"]
        implement [import="lib/implement.fabro"]
        fan_out [shape=component]
        lint [shape=parallelogram, script="make lint"]
        test [prompt="Run the tests"]
        join [shape=tripleoctagon]
        exit [shape=Msquare]
        start -> spec -> implement -> fan_out
        fan_out -> lint
        fan_out -> test
        lint -> join
        test -> join
        join -> exit
    }"#;

    const DELIVER_FILES: &[(&str, &str)] = &[
        ("workflow.fabro", DELIVER_ROOT),
        (
            "lib/spec.fabro",
            r#"digraph Spec {
                start [shape=Mdiamond]
                draft [prompt="Draft the spec"]
                gate [shape=hexagon, label="Approve the spec?"]
                approved [shape=parallelogram, script="true"]
                exit [shape=Msquare]
                start -> draft -> gate
                gate -> approved [label="[A] Approve"]
                gate -> draft [label="[R] Revise"]
                approved -> exit
            }"#,
        ),
        (
            "lib/implement.fabro",
            r#"digraph Implement {
                start [shape=Mdiamond]
                setup [import="setup.fabro"]
                code [prompt="Write code", class="heavy"]
                checks [import="checks.fabro"]
                gate [shape=hexagon, label="Do you approve this implementation, including every one of the changed files?"]
                done [shape=parallelogram, script="true"]
                exit [shape=Msquare]
                start -> setup -> code -> checks -> gate
                gate -> done [label="[A] Approve"]
                gate -> code [label="[R] Revise"]
                done -> exit
            }"#,
        ),
        (
            "lib/setup.fabro",
            r#"digraph Setup {
                start [shape=Mdiamond]
                setup [shape=parallelogram, script="true"]
                exit [shape=Msquare]
                start -> setup -> exit
            }"#,
        ),
        (
            "lib/checks.fabro",
            r#"digraph Checks {
                start [shape=Mdiamond]
                verify [shape=parallelogram, script="make test"]
                fixup [prompt="Fix"]
                report [shape=parallelogram, script="true"]
                exit [shape=Msquare]
                start -> verify
                verify -> report
                verify -> fixup [condition="outcome=failed"]
                fixup -> verify
                report -> exit
            }"#,
        ),
    ];

    fn render(selection: &ExpandSelection) -> String {
        render_admitted_dot(&admit(DELIVER_FILES), Some(DELIVER_ROOT), selection)
    }

    fn prefixes(prefixes: &[&str]) -> ExpandSelection {
        ExpandSelection::Prefixes(
            prefixes
                .iter()
                .map(|prefix| (*prefix).to_string())
                .collect(),
        )
    }

    /// The body of the cluster `name`, between its braces.
    fn cluster_body<'a>(dot: &'a str, name: &str) -> &'a str {
        let open = format!("subgraph \"{name}\" {{");
        let start = dot
            .find(&open)
            .unwrap_or_else(|| panic!("no cluster `{name}` in:\n{dot}"))
            + open.len();
        let mut depth = 1;
        for (index, ch) in dot[start..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &dot[start..start + index];
                    }
                }
                _ => {}
            }
        }
        panic!("cluster `{name}` is not closed in:\n{dot}");
    }

    /// The node statements' ids, in order.
    fn node_ids(dot: &str) -> Vec<&str> {
        dot.lines()
            .map(str::trim)
            .filter(|line| line.starts_with('"') && !line.contains("->"))
            .filter_map(|line| line[1..].split_once('"').map(|(id, _)| id))
            .collect()
    }

    fn edge_lines(dot: &str) -> Vec<&str> {
        dot.lines()
            .map(str::trim)
            .filter(|line| line.contains(" -> "))
            .collect()
    }

    #[test]
    fn expand_selection_parses_the_query_value() {
        assert_eq!(ExpandSelection::parse(None), ExpandSelection::None);
        assert_eq!(ExpandSelection::parse(Some("")), ExpandSelection::None);
        assert_eq!(ExpandSelection::parse(Some(" , ,")), ExpandSelection::None);
        assert_eq!(ExpandSelection::parse(Some("all")), ExpandSelection::All);
        assert_eq!(ExpandSelection::parse(Some("ALL")), ExpandSelection::All);
        assert_eq!(
            ExpandSelection::parse(Some("implement, implement.checks,,")),
            prefixes(&["implement", "implement.checks"])
        );
    }

    #[test]
    fn subworkflows_render_collapsed_by_default() {
        let dot = render(&ExpandSelection::None);

        assert!(!dot.contains("subgraph"), "{dot}");
        assert_eq!(node_ids(&dot), vec![
            "start",
            "fan_out",
            "lint",
            "test",
            "join",
            "exit",
            "spec",
            "implement"
        ]);
        assert!(
            dot.contains(
                r#""implement" [label="implement", class="subworkflow collapsed", shape=folder"#
            ),
            "{dot}"
        );
        assert!(dot.contains(r#"tooltip="7 stages""#), "{dot}");
        assert_eq!(edge_lines(&dot), vec![
            r#""fan_out" -> "lint""#,
            r#""fan_out" -> "test""#,
            r#""implement" -> "fan_out""#,
            r#""join" -> "exit""#,
            r#""lint" -> "join""#,
            r#""spec" -> "implement""#,
            r#""start" -> "spec""#,
            r#""test" -> "join""#,
        ]);
    }

    #[test]
    fn an_expanded_subworkflow_is_a_cluster_of_its_stages_and_collapsed_children() {
        let dot = render(&prefixes(&["implement"]));

        let body = cluster_body(&dot, "cluster_implement");
        assert!(body.contains(r#"id="cluster_implement""#), "{body}");
        assert!(body.contains(r#"class="subworkflow expanded""#), "{body}");
        assert!(body.contains(r#"label="implement""#), "{body}");
        assert!(body.contains(r#"style="rounded,dashed""#), "{body}");
        assert_eq!(node_ids(body), vec![
            "implement.code",
            "implement.gate",
            "implement.done",
            "implement.setup.setup",
            "implement.checks",
        ]);
        // A single-stage import is a stage of its parent, never a group.
        assert!(!dot.contains(r#""implement.setup" "#), "{dot}");
        assert!(
            body.contains(
                r#""implement.setup.setup" [label="setup", shape="parallelogram", class="setup implement"]"#
            ),
            "{body}"
        );
        assert!(
            body.contains(
                r#""implement.code" [label="code", shape="box", class="heavy implement"]"#
            ),
            "{body}"
        );
        assert!(
            body.contains(r#""implement.checks" [label="checks", class="subworkflow collapsed""#)
        );
        // The gate's question is cut for the node and kept in the tooltip.
        assert!(
            body.contains(
                r#""implement.gate" [label="Do you approve this implementation…", shape="hexagon", class="implement", tooltip="Do you approve this implementation, including every one of the changed files?"]"#
            ),
            "{body}"
        );
        // The other subworkflow stays collapsed outside the cluster.
        assert!(!body.contains(r#""spec""#));
        assert!(dot.contains(r#""spec" [label="spec", class="subworkflow collapsed""#));

        let edges = edge_lines(&dot);
        for expected in [
            r#""spec" -> "implement.setup.setup""#,
            r#""implement.setup.setup" -> "implement.code""#,
            r#""implement.code" -> "implement.checks""#,
            r#""implement.checks" -> "implement.gate""#,
            r#""implement.gate" -> "implement.done" [label="[A] Approve"]"#,
            r#""implement.gate" -> "implement.code" [label="[R] Revise"]"#,
            r#""implement.done" -> "fan_out""#,
        ] {
            assert!(
                edges.contains(&expected),
                "missing {expected} in {edges:#?}"
            );
        }
        assert!(!dot.contains(r#""implement" "#), "{dot}");
        assert!(!dot.contains(r#""implement.checks" -> "implement.checks""#));
    }

    #[test]
    fn expanding_a_nested_subworkflow_expands_its_parent() {
        let dot = render(&prefixes(&["implement.checks"]));

        let outer = cluster_body(&dot, "cluster_implement");
        let inner = cluster_body(outer, "cluster_implement_checks");
        assert!(
            inner.contains(r#"id="cluster_implement.checks""#),
            "{inner}"
        );
        assert!(inner.contains(r#"label="checks""#), "{inner}");
        assert_eq!(node_ids(inner), vec![
            "implement.checks.verify",
            "implement.checks.fixup",
            "implement.checks.report",
        ]);
        let edges = edge_lines(&dot);
        for expected in [
            r#""implement.code" -> "implement.checks.verify""#,
            r#""implement.checks.verify" -> "implement.checks.fixup" [tooltip="outcome=failed"]"#,
            r#""implement.checks.fixup" -> "implement.checks.verify""#,
            r#""implement.checks.report" -> "implement.gate""#,
        ] {
            assert!(
                edges.contains(&expected),
                "missing {expected} in {edges:#?}"
            );
        }
        assert!(!dot.contains(r#""implement.checks" "#), "{dot}");
    }

    #[test]
    fn expand_all_opens_every_subworkflow() {
        let dot = render(&ExpandSelection::All);

        assert!(!dot.contains("subworkflow collapsed"), "{dot}");
        let spec = cluster_body(&dot, "cluster_spec");
        assert_eq!(node_ids(spec), vec![
            "spec.draft",
            "spec.gate",
            "spec.approved"
        ]);
        assert!(spec.contains(r#""spec.gate" [label="Approve the spec?", shape="hexagon""#));
        cluster_body(
            cluster_body(&dot, "cluster_implement"),
            "cluster_implement_checks",
        );
        assert_eq!(dot, render(&prefixes(&["spec", "implement.checks"])));
    }

    #[test]
    fn unknown_or_folded_prefixes_expand_only_their_ancestors() {
        // `implement.setup` folded into `implement`; asking for it opens
        // its parent and nothing else.
        let dot = render(&prefixes(&["implement.setup", "nope"]));

        cluster_body(&dot, "cluster_implement");
        assert!(!dot.contains("cluster_implement_checks"), "{dot}");
        assert!(dot.contains(r#""spec" [label="spec", class="subworkflow collapsed""#));
    }

    #[test]
    fn parallel_branches_keep_their_fork_edges_and_shapes() {
        let dot = render(&ExpandSelection::None);

        assert!(
            dot.contains(r#""lint" [label="lint", shape="parallelogram"]"#),
            "{dot}"
        );
        assert!(
            dot.contains(r#""fan_out" [label="fan_out", shape="component"]"#),
            "{dot}"
        );
        assert!(
            dot.contains(r#""join" [label="join", shape="tripleoctagon"]"#),
            "{dot}"
        );
    }

    #[test]
    fn the_direction_comes_from_the_root_source() {
        let admitted = admit(DELIVER_FILES);
        assert!(render(&ExpandSelection::None).contains("rankdir=TB"));
        let dot = render_admitted_dot(&admitted, None, &ExpandSelection::None);
        assert!(dot.contains("rankdir=LR"), "{dot}");
        assert!(dot.starts_with("digraph \"Deliver\" {"), "{dot}");
        assert_eq!(
            rankdir_of(r#"digraph { graph [rankdir="bt"] }"#),
            Some("BT")
        );
        assert_eq!(rankdir_of("digraph { a -> b }"), None);
    }

    #[test]
    fn a_flat_workflow_renders_its_source_unchanged() {
        let source = r#"digraph Flat {
            start [shape=Mdiamond]
            plan [prompt="Plan"]
            exit [shape=Msquare]
            start -> plan -> exit
        }"#;
        let admitted = admit(&[("workflow.fabro", source)]);

        assert_eq!(
            render_admitted_dot(&admitted, Some(source), &ExpandSelection::All),
            source
        );
        let dot = render_admitted_dot(&admitted, None, &ExpandSelection::All);
        assert!(!dot.contains("subworkflow"), "{dot}");
        assert!(!dot.contains("subgraph"), "{dot}");
        assert_eq!(node_ids(&dot), vec!["start", "plan", "exit"]);
    }

    #[test]
    fn a_hand_written_dotted_id_is_a_stage_not_a_group() {
        let source = r#"digraph Dotted {
            start [shape=Mdiamond]
            review [prompt="Review"]
            "review.notes" [prompt="Take notes"]
            "review.summary" [prompt="Summarize"]
            exit [shape=Msquare]
            start -> review -> "review.notes" -> "review.summary" -> exit
        }"#;
        let admitted = admit(&[("workflow.fabro", source)]);

        assert_eq!(
            render_admitted_dot(&admitted, Some(source), &ExpandSelection::None),
            source
        );
        let dot = render_admitted_dot(&admitted, None, &ExpandSelection::None);
        assert!(
            dot.contains(r#""review.notes" [label="review.notes""#),
            "{dot}"
        );
    }

    #[test]
    fn namespace_groups_fold_single_child_prefixes() {
        let groups = namespace_groups([
            "a.x",
            "a.y",
            "a.only.one",
            "b.c.d",
            "b.c.e",
            "solo.leaf",
            "c",
            "c.d",
            "c.e",
        ]);

        // `a.only` and `solo` hold one item each, `b` holds only `b.c`, and
        // `c` is a stage.
        assert_eq!(groups.into_iter().collect::<Vec<_>>(), vec!["a", "b.c"]);
    }

    #[test]
    fn clusters_whose_prefixes_sanitize_alike_stay_apart() {
        let source = r#"digraph Twins {
            start [shape=Mdiamond]
            "fix-up.a" [prompt="A"]
            "fix-up.b" [prompt="B"]
            "fix_up.a" [prompt="C"]
            "fix_up.b" [prompt="D"]
            exit [shape=Msquare]
            start -> "fix-up.a" -> "fix-up.b" -> "fix_up.a" -> "fix_up.b" -> exit
        }"#;
        let admitted = admit(&[("workflow.fabro", source)]);

        let dot = render_admitted_dot(&admitted, Some(source), &ExpandSelection::All);

        assert_eq!(node_ids(cluster_body(&dot, "cluster_fix_up")), vec![
            "fix-up.a", "fix-up.b"
        ]);
        assert_eq!(node_ids(cluster_body(&dot, "cluster_fix_up__1")), vec![
            "fix_up.a", "fix_up.b"
        ]);
    }

    #[test]
    fn long_labels_are_cut_at_a_word() {
        assert_eq!(truncate_label("Short"), "Short");
        assert_eq!(
            truncate_label("Review the architecture gaps and approve the remediation plan"),
            "Review the architecture gaps and…"
        );
        assert_eq!(quote("say \"hi\"\\"), r#""say \"hi\"\\""#);
    }

    #[test]
    fn run_graph_keeps_imported_stage_ids_and_labels() {
        let graph = run_graph(&admit(DELIVER_FILES));

        assert_eq!(
            graph.node("implement.code").unwrap().label,
            "implement.code"
        );
        assert_eq!(
            graph.node("implement.gate").unwrap().kind,
            StageHandler::Human
        );
        assert!(graph.node("implement.checks").is_none());
        assert!(edges(&graph).contains(&("spec.approved", "implement.setup.setup")));
    }
}
