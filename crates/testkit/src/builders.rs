//! Object-Mother / Test-Data-Builder helpers for the P1 domain value objects. Everything is minted
//! from a fixed `SeqIdGenerator` so fixtures are byte-stable.

use domain::{
    CaptureMethod, Confidence, Datum, DatumId, DatumValue, EdgeId, Extractor, ExtractorVersion,
    Field, IdGenerator, IdentityId, Person, PersonId, Polarity, Provenance, SourceAuthority,
    SourceId, SourceUrl, SubjectRef, TenantId, Timestamp, ValidInterval,
};
use time::OffsetDateTime;
use time::macros::datetime;

use crate::seams::SeqIdGenerator;

/// A deterministic mint of typed ids drawn from a single monotonic UUIDv7 sequence (so
/// "lowest UUIDv7" is "earliest minted" — handy for canonicalization tests).
pub struct Mint {
    ids: SeqIdGenerator,
}

impl Default for Mint {
    fn default() -> Self {
        Self::new()
    }
}

impl Mint {
    /// A fresh mint pinned to a fixed base timestamp + counter.
    #[must_use]
    pub fn new() -> Self {
        Self {
            ids: SeqIdGenerator::starting_at(1_577_836_800_000, 0),
        }
    }

    /// A fresh person id.
    pub fn person(&self) -> PersonId {
        PersonId(self.ids.next_id())
    }

    /// A fresh identity id.
    pub fn identity(&self) -> IdentityId {
        IdentityId(self.ids.next_id())
    }

    /// A fresh datum id.
    pub fn datum(&self) -> DatumId {
        DatumId(self.ids.next_id())
    }

    /// A fresh edge id.
    pub fn edge(&self) -> EdgeId {
        EdgeId(self.ids.next_id())
    }

    /// A fresh tenant id.
    pub fn tenant(&self) -> TenantId {
        TenantId(self.ids.next_id())
    }
}

/// A default, valid provenance for tests. Vary fields via [`ProvenanceBuilder`].
#[must_use]
pub fn sample_provenance() -> Provenance {
    Provenance {
        source_id: SourceId::new("public_web").expect("valid source id"),
        source_url: SourceUrl::new("https://example.test/subject").expect("valid url"),
        source_authority: SourceAuthority(50),
        captured_at: Timestamp::new(datetime!(2020-01-02 00:00:00 UTC)),
        method: CaptureMethod::PublicWebFetch,
        extractor: Extractor {
            name: "testkit".to_string(),
            version: ExtractorVersion(1),
        },
        confidence: Confidence::certain(),
        raw_sha256: None,
        final_url: None,
        http_status: None,
        content_type: None,
    }
}

/// Builder for a [`Person`].
pub struct PersonBuilder {
    id: PersonId,
    tenant: TenantId,
    display_name: Option<String>,
    identities: Vec<IdentityId>,
}

impl PersonBuilder {
    /// A person with the given id/tenant.
    #[must_use]
    pub fn new(id: PersonId, tenant: TenantId) -> Self {
        Self {
            id,
            tenant,
            display_name: None,
            identities: Vec::new(),
        }
    }

    /// Set the display name.
    #[must_use]
    pub fn display_name(mut self, name: &str) -> Self {
        self.display_name = Some(name.to_string());
        self
    }

    /// Attach an identity.
    #[must_use]
    pub fn identity(mut self, id: IdentityId) -> Self {
        self.identities.push(id);
        self
    }

    /// Build.
    #[must_use]
    pub fn build(self) -> Person {
        let mut p = Person::new(self.id, self.tenant, self.display_name);
        for id in self.identities {
            p = p.with_identity(id);
        }
        p
    }
}

/// Builder for a [`Datum`] with knobs for the survivorship ordering fields.
pub struct DatumBuilder {
    id: DatumId,
    tenant: TenantId,
    subject: SubjectRef,
    field: Field,
    value: DatumValue,
    polarity: Polarity,
    confidence: Confidence,
    provenance: Provenance,
    valid_from: OffsetDateTime,
}

impl DatumBuilder {
    /// A datum with sensible defaults (asserted, confidence 1.0, sample provenance).
    #[must_use]
    pub fn new(id: DatumId, tenant: TenantId, subject: SubjectRef, field: Field) -> Self {
        Self {
            id,
            tenant,
            subject,
            field,
            value: DatumValue::Text("value".to_string()),
            polarity: Polarity::Asserted,
            confidence: Confidence::certain(),
            provenance: sample_provenance(),
            valid_from: datetime!(2020-01-01 00:00:00 UTC),
        }
    }

    /// Set the value.
    #[must_use]
    pub fn value(mut self, v: DatumValue) -> Self {
        self.value = v;
        self
    }

    /// Set the confidence (clamped).
    #[must_use]
    pub fn confidence(mut self, c: f64) -> Self {
        self.confidence = Confidence::clamp(c);
        self.provenance.confidence = self.confidence;
        self
    }

    /// Set the polarity.
    #[must_use]
    pub fn polarity(mut self, p: Polarity) -> Self {
        self.polarity = p;
        self
    }

    /// Set the source authority rank.
    #[must_use]
    pub fn authority(mut self, rank: u8) -> Self {
        self.provenance.source_authority = SourceAuthority(rank);
        self
    }

    /// Set the extractor version.
    #[must_use]
    pub fn extractor_version(mut self, v: u32) -> Self {
        self.provenance.extractor.version = ExtractorVersion(v);
        self
    }

    /// Set the capture timestamp.
    #[must_use]
    pub fn captured_at(mut self, at: OffsetDateTime) -> Self {
        self.provenance.captured_at = Timestamp::new(at);
        self
    }

    /// Build.
    #[must_use]
    pub fn build(self) -> Datum {
        Datum {
            id: self.id,
            tenant: self.tenant,
            subject: self.subject,
            field: self.field,
            value: self.value,
            polarity: self.polarity,
            confidence: self.confidence,
            provenance: self.provenance,
            source_span: None,
            valid_time: ValidInterval {
                from: Timestamp::new(self.valid_from),
                to: None,
            },
        }
    }
}
