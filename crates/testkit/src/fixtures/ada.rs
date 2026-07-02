//! The canonical "Ada Lovelace" fixture: a candidate plus four LEAF associates. Under a Dev
//! (allowed) policy at depth 1 the frontier fully drains (Completed); under a Compliant (gated)
//! policy it stops at `AssociateExpansionGated` after the candidate. Also supplies a conflicting
//! datum set for the survivorship golden.

use std::collections::{BTreeMap, BTreeSet};

use domain::{
    Confidence, Datum, DatumValue, Depth, Edge, Field, FrontierStep, Neighbor, Person, PersonId,
    Polarity, Relation, ScanBudget, ScanConfig, ScanFrontier, ScanOutcome, StaticExpansionPolicy,
    SubjectRef, TenantId, Timestamp, ValidInterval,
};
use time::macros::datetime;

use crate::builders::{DatumBuilder, Mint, PersonBuilder, sample_provenance};

/// A deterministic, serializable projection of a frontier run over the fixture: the terminal
/// outcome plus the expanded/boundary node sets and the persons/edges among the expanded subgraph.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ScanResult {
    /// The terminal outcome.
    pub outcome: ScanOutcome,
    /// Expanded (visited) node ids, sorted.
    pub expanded: Vec<PersonId>,
    /// Drawn-but-not-expanded (boundary) node ids, sorted.
    pub boundary: Vec<PersonId>,
    /// Persons among the expanded subgraph, sorted by id.
    pub persons: Vec<Person>,
    /// Edges whose endpoints are both expanded, sorted by id.
    pub edges: Vec<Edge>,
}

/// A deterministic Ada + 4 associates neighbourhood.
pub struct AdaFixture {
    mint: Mint,
    /// Owning tenant.
    pub tenant: TenantId,
    /// The candidate.
    pub ada: Person,
    /// Four leaf associates.
    pub associates: Vec<Person>,
    /// Edges from Ada to each associate.
    pub edges: Vec<Edge>,
    /// A couple of datums about Ada.
    pub datums: Vec<Datum>,
    neighbours: BTreeMap<PersonId, Vec<Neighbor>>,
}

fn valid_interval() -> ValidInterval {
    ValidInterval {
        from: Timestamp::new(datetime!(2020-01-01 00:00:00 UTC)),
        to: None,
    }
}

impl Default for AdaFixture {
    fn default() -> Self {
        Self::build()
    }
}

impl AdaFixture {
    /// Build the fixture deterministically.
    #[must_use]
    pub fn build() -> Self {
        let mint = Mint::new();
        let tenant = mint.tenant();
        let ada = PersonBuilder::new(mint.person(), tenant)
            .display_name("Ada Lovelace")
            .build();

        let names = [
            "Charles Babbage",
            "Mary Somerville",
            "Augustus De Morgan",
            "Michael Faraday",
        ];
        let associates: Vec<Person> = names
            .iter()
            .map(|n| {
                PersonBuilder::new(mint.person(), tenant)
                    .display_name(n)
                    .build()
            })
            .collect();

        let edge_confs = [0.9, 0.8, 0.7, 0.6];
        let mut edges = Vec::new();
        for (i, assoc) in associates.iter().enumerate() {
            let relation = match i {
                0 => Relation::Tagged,
                1 => Relation::Mentioned,
                2 => Relation::AppearsWith,
                _ => Relation::Follows,
            };
            let edge = Edge::connect(
                mint.edge(),
                &ada,
                assoc,
                relation,
                true,
                Confidence::clamp(edge_confs[i]),
                sample_provenance(),
                None,
                valid_interval(),
            )
            .expect("same-tenant edge");
            edges.push(edge);
        }

        // Ada's neighbours = the 4 associates (edge confidence drives frontier ordering).
        // Associates are LEAVES (no neighbours) so a Dev depth-1 scan drains to Completed.
        let mut neighbours = BTreeMap::new();
        let ada_neighbours: Vec<Neighbor> = associates
            .iter()
            .zip(edges.iter())
            .map(|(assoc, edge)| Neighbor {
                node: assoc.id,
                via: Some(edge.id),
                edge_confidence: edge.confidence,
            })
            .collect();
        neighbours.insert(ada.id, ada_neighbours);
        for assoc in &associates {
            neighbours.insert(assoc.id, Vec::new());
        }

        let datums = vec![
            DatumBuilder::new(
                mint.datum(),
                tenant,
                SubjectRef::Person(ada.id),
                Field::Name,
            )
            .value(DatumValue::Text("Ada Lovelace".to_string()))
            .build(),
            DatumBuilder::new(
                mint.datum(),
                tenant,
                SubjectRef::Person(ada.id),
                Field::Skill,
            )
            .value(DatumValue::Text("mathematics".to_string()))
            .build(),
        ];

        Self {
            mint,
            tenant,
            ada,
            associates,
            edges,
            datums,
            neighbours,
        }
    }

    /// The candidate's id.
    #[must_use]
    pub fn ada_id(&self) -> PersonId {
        self.ada.id
    }

    /// The (canned) neighbours of a node, for the frontier pump.
    #[must_use]
    pub fn neighbours_of(&self, node: PersonId) -> Vec<Neighbor> {
        self.neighbours.get(&node).cloned().unwrap_or_default()
    }

    /// Run the frontier over the fixture under `policy` and project the deterministic result.
    #[must_use]
    pub fn run_scan(
        &self,
        max_depth: u16,
        budget: u32,
        policy: &StaticExpansionPolicy,
    ) -> ScanResult {
        let mut frontier = ScanFrontier::new(
            ScanConfig {
                max_depth: Depth(max_depth),
                budget: ScanBudget(budget),
                tenant: self.tenant,
            },
            self.ada.id,
        );
        loop {
            match frontier.poll() {
                FrontierStep::Terminal(_) => break,
                FrontierStep::Expand(item) => {
                    let neighbours = self.neighbours_of(item.node);
                    frontier
                        .record_expansion(item.node, neighbours, policy)
                        .expect("expansion before terminal");
                }
            }
        }

        let visited: BTreeSet<PersonId> = frontier.visited().copied().collect();
        let boundary: BTreeSet<PersonId> = frontier.boundary().copied().collect();

        let mut persons: Vec<Person> = std::iter::once(&self.ada)
            .chain(self.associates.iter())
            .filter(|p| visited.contains(&p.id))
            .cloned()
            .collect();
        persons.sort_by_key(|p| p.id);

        let mut edges: Vec<Edge> = self
            .edges
            .iter()
            .filter(|e| visited.contains(&e.src) && visited.contains(&e.dst))
            .cloned()
            .collect();
        edges.sort_by_key(|e| e.id);

        ScanResult {
            outcome: frontier.outcome().cloned().expect("terminal set"),
            expanded: visited.into_iter().collect(),
            boundary: boundary.into_iter().collect(),
            persons,
            edges,
        }
    }

    /// A conflicting set of `Name` datums for Ada: several asserted candidates plus a higher-
    /// confidence NEGATED claim (retained by `rank`, never chosen by `golden`) and an uncertain one.
    #[must_use]
    pub fn conflicting_name_datums(&self) -> Vec<Datum> {
        let subject = SubjectRef::Person(self.ada.id);
        vec![
            // Best asserted: high confidence, high authority.
            DatumBuilder::new(self.mint.datum(), self.tenant, subject, Field::Name)
                .value(DatumValue::Text("Ada Lovelace".to_string()))
                .confidence(0.90)
                .authority(80)
                .build(),
            // Same confidence, lower authority -> loses the authority tiebreak.
            DatumBuilder::new(self.mint.datum(), self.tenant, subject, Field::Name)
                .value(DatumValue::Text("Ada King-Noel".to_string()))
                .confidence(0.90)
                .authority(60)
                .build(),
            // Higher authority but lower confidence -> confidence dominates.
            DatumBuilder::new(self.mint.datum(), self.tenant, subject, Field::Name)
                .value(DatumValue::Text("A. Lovelace".to_string()))
                .confidence(0.70)
                .authority(95)
                .build(),
            // Highest confidence overall, but NEGATED -> ranks first, never becomes golden.
            DatumBuilder::new(self.mint.datum(), self.tenant, subject, Field::Name)
                .value(DatumValue::Text("Ada Byron".to_string()))
                .confidence(0.95)
                .authority(70)
                .polarity(Polarity::Negated)
                .build(),
            // Uncertain -> retained, never golden.
            DatumBuilder::new(self.mint.datum(), self.tenant, subject, Field::Name)
                .value(DatumValue::Text("Countess Lovelace".to_string()))
                .confidence(0.50)
                .authority(40)
                .polarity(Polarity::Uncertain)
                .build(),
        ]
    }
}
