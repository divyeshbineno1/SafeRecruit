//! Shared, pure wire-contract renderers used by BOTH driving adapters (CLI + API) so they cannot
//! drift. Currently: the graph contract (CLI/API parity mechanism).

pub mod graph;

pub use graph::{
    DatumContract, EdgeContract, GraphContract, GraphView, GraphViewNode, NodeContract, ReportRef,
    project_datums, render_graph_contract,
};
