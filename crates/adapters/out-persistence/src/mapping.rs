//! Row <-> domain mapping + the string encodings the SQL columns use. Deterministic; no `HashMap`.

use application::RepoError;
use domain::{
    AssertionId, CaptureMethod, Confidence, Datum, DatumId, DatumValue, Edge, EdgeId, Extractor,
    ExtractorVersion, Field, PersonId, Polarity, Provenance, Relation, SourceAuthority, SourceId,
    SourceUrl, SubjectRef, TenantId, Timestamp, ValidInterval,
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::error::map_json;

/// `(subject_kind, subject_id)` for a datum subject.
pub(crate) fn subject_parts(s: SubjectRef) -> (&'static str, Uuid) {
    match s {
        SubjectRef::Person(p) => ("person", p.0),
        SubjectRef::Identity(i) => ("identity", i.0),
    }
}

pub(crate) fn subject_from(kind: &str, id: Uuid) -> SubjectRef {
    match kind {
        "identity" => SubjectRef::Identity(domain::IdentityId(id)),
        _ => SubjectRef::Person(PersonId(id)),
    }
}

/// The SQL `predicate` for a field.
pub(crate) fn predicate_of_field(f: &Field) -> String {
    match f {
        Field::Other(s) => s.to_string(),
        other => serde_json::to_value(other)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default(),
    }
}

/// The field for a SQL `predicate`.
pub(crate) fn field_from_predicate(p: &str) -> Field {
    match p {
        "name" => Field::Name,
        "handle" => Field::Handle,
        "employer" => Field::Employer,
        "university" => Field::University,
        "skill" => Field::Skill,
        "title" => Field::Title,
        "location" => Field::Location,
        "bio" => Field::Bio,
        "reference" => Field::Reference,
        other => Field::Other(other.into()),
    }
}

pub(crate) fn capture_method_str(m: CaptureMethod) -> &'static str {
    match m {
        CaptureMethod::ConsentedOAuth => "oauth",
        CaptureMethod::PublicWebFetch => "fetch",
        CaptureMethod::BrowserRender => "browser",
        CaptureMethod::LicensedProvider => "licensed",
        CaptureMethod::Manual => "manual",
        CaptureMethod::Derived => "derived",
    }
}

pub(crate) fn capture_method_from(s: &str) -> CaptureMethod {
    match s {
        "oauth" => CaptureMethod::ConsentedOAuth,
        "browser" => CaptureMethod::BrowserRender,
        "licensed" => CaptureMethod::LicensedProvider,
        "manual" => CaptureMethod::Manual,
        "derived" => CaptureMethod::Derived,
        _ => CaptureMethod::PublicWebFetch,
    }
}

pub(crate) fn polarity_str(p: Polarity) -> &'static str {
    match p {
        Polarity::Asserted => "asserted",
        Polarity::Negated => "negated",
        Polarity::Uncertain => "uncertain",
    }
}

pub(crate) fn polarity_from(s: &str) -> Polarity {
    match s {
        "negated" => Polarity::Negated,
        "uncertain" => Polarity::Uncertain,
        _ => Polarity::Asserted,
    }
}

/// `object_kind` for a datum value.
pub(crate) fn object_kind_str(v: &DatumValue) -> &'static str {
    match v {
        DatumValue::Unavailable(_) => "unavailable",
        _ => "literal",
    }
}

/// The deterministic edge subject id: `uuid_v5(tenant, endpoint_a, endpoint_b, relation, directed)`
/// with endpoints canonically ordered for an undirected edge (matches the testkit reference store).
pub(crate) fn edge_subject_id(tenant: TenantId, edge: &Edge) -> Uuid {
    let (a, b) = if edge.directed || edge.src.0 <= edge.dst.0 {
        (edge.src, edge.dst)
    } else {
        (edge.dst, edge.src)
    };
    let mut name = Vec::with_capacity(64);
    name.extend_from_slice(tenant.0.as_bytes());
    name.extend_from_slice(a.0.as_bytes());
    name.extend_from_slice(b.0.as_bytes());
    name.extend_from_slice(
        serde_json::to_string(&edge.relation)
            .unwrap_or_default()
            .as_bytes(),
    );
    name.push(u8::from(edge.directed));
    Uuid::new_v5(&Uuid::NAMESPACE_OID, &name)
}

pub(crate) fn relation_str(r: &Relation) -> String {
    serde_json::to_value(r)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "other".to_string())
}

pub(crate) fn relation_from(s: &str) -> Relation {
    match s {
        "tagged" => Relation::Tagged,
        "mentioned" => Relation::Mentioned,
        "appears_with" => Relation::AppearsWith,
        "follows" => Relation::Follows,
        "employs" => Relation::Employs,
        "studied_with" => Relation::StudiedWith,
        "same_as" => Relation::SameAs,
        other => Relation::Other(other.into()),
    }
}

/// A row of an `edge` assertion JOINed to its `source`, with canonical-resolved endpoints, sufficient
/// to rebuild a domain `Edge` for the graph contract.
#[derive(sqlx::FromRow)]
pub(crate) struct EdgeRow {
    pub assertion_id: Uuid,
    pub tenant_id: Uuid,
    pub csrc: Uuid,
    pub cdst: Uuid,
    pub relation: String,
    pub directed: bool,
    pub confidence: f64,
    pub prov_confidence: f64,
    pub method: String,
    pub extractor: String,
    pub extractor_version: String,
    pub valid_from: OffsetDateTime,
    pub valid_to: Option<OffsetDateTime>,
    pub source_kind: String,
    pub origin_url: Option<String>,
    pub authority: i16,
    pub captured_at: OffsetDateTime,
}

impl EdgeRow {
    /// Reconstruct the domain `Edge` (endpoints already canonical; provenance from the joined source).
    pub(crate) fn into_edge(self) -> Result<Edge, RepoError> {
        let provenance = Provenance {
            source_id: SourceId::new(&self.source_kind)
                .map_err(|e| RepoError::Mapping(e.to_string()))?,
            source_url: SourceUrl::new(self.origin_url.as_deref().unwrap_or("about:blank"))
                .map_err(|e| RepoError::Mapping(e.to_string()))?,
            source_authority: SourceAuthority(self.authority.max(0) as u8),
            captured_at: Timestamp::new(self.captured_at),
            method: capture_method_from(&self.method),
            extractor: Extractor {
                name: self.extractor,
                version: ExtractorVersion(self.extractor_version.parse().unwrap_or(0)),
            },
            confidence: Confidence::clamp(self.prov_confidence),
            raw_sha256: None,
            final_url: None,
            http_status: None,
            content_type: None,
        };
        Ok(Edge {
            id: EdgeId(self.assertion_id),
            tenant: TenantId(self.tenant_id),
            src: PersonId(self.csrc),
            dst: PersonId(self.cdst),
            relation: relation_from(&self.relation),
            directed: self.directed,
            confidence: Confidence::clamp(self.confidence),
            provenance,
            source_span: None,
            valid_time: ValidInterval {
                from: Timestamp::new(self.valid_from),
                to: self.valid_to.map(Timestamp::new),
            },
        })
    }
}

/// A row of `assertion` JOINed to its `source`, sufficient to rebuild a domain `Datum`.
#[derive(sqlx::FromRow)]
pub(crate) struct DatumRow {
    pub assertion_id: Uuid,
    pub tenant_id: Uuid,
    pub subject_kind: String,
    pub subject_id: Uuid,
    pub predicate: String,
    pub value_json: serde_json::Value,
    pub polarity: String,
    pub confidence: f64,
    pub prov_confidence: f64,
    pub method: String,
    pub extractor: String,
    pub extractor_version: String,
    pub valid_from: OffsetDateTime,
    pub valid_to: Option<OffsetDateTime>,
    pub source_kind: String,
    pub origin_url: Option<String>,
    pub authority: i16,
    pub captured_at: OffsetDateTime,
}

impl DatumRow {
    /// Reconstruct the domain `Datum` (provenance rebuilt from the joined source columns).
    pub(crate) fn into_datum(self) -> Result<Datum, RepoError> {
        let value: DatumValue = serde_json::from_value(self.value_json).map_err(map_json)?;
        let provenance = Provenance {
            source_id: SourceId::new(&self.source_kind)
                .map_err(|e| RepoError::Mapping(e.to_string()))?,
            source_url: SourceUrl::new(self.origin_url.as_deref().unwrap_or("about:blank"))
                .map_err(|e| RepoError::Mapping(e.to_string()))?,
            source_authority: SourceAuthority(self.authority.max(0) as u8),
            captured_at: Timestamp::new(self.captured_at),
            method: capture_method_from(&self.method),
            extractor: Extractor {
                name: self.extractor,
                version: ExtractorVersion(self.extractor_version.parse().unwrap_or(0)),
            },
            confidence: Confidence::clamp(self.prov_confidence),
            // P2 persisted datums carry no HTTP capture context (P4 wires the raw_sha256 link).
            raw_sha256: None,
            final_url: None,
            http_status: None,
            content_type: None,
        };
        Ok(Datum {
            id: DatumId(self.assertion_id),
            tenant: TenantId(self.tenant_id),
            subject: subject_from(&self.subject_kind, self.subject_id),
            field: field_from_predicate(&self.predicate),
            value,
            polarity: polarity_from(&self.polarity),
            confidence: Confidence::clamp(self.confidence),
            provenance,
            source_span: None,
            valid_time: ValidInterval {
                from: Timestamp::new(self.valid_from),
                to: self.valid_to.map(Timestamp::new),
            },
        })
    }
}

/// A `PersonBuilder`-free helper: the raw person id for a subject (identities share the id space).
pub(crate) fn subject_person(s: SubjectRef) -> PersonId {
    match s {
        SubjectRef::Person(p) => p,
        SubjectRef::Identity(i) => PersonId(i.0),
    }
}

/// The assertion-id form of a domain id.
pub(crate) fn assertion_id_of(id: Uuid) -> AssertionId {
    AssertionId(id)
}
