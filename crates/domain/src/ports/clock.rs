//! The wall-clock seam.

/// A source of the current instant. Domain code MUST call this, never
/// `time::OffsetDateTime::now_utc()`, so time can be frozen in tests.
///
/// # Example — inject a frozen clock (this is exactly how tests pin `generated_at`):
/// ```
/// use domain::Clock;
/// use time::OffsetDateTime;
///
/// struct Frozen(OffsetDateTime);
/// impl Clock for Frozen {
///     fn now(&self) -> OffsetDateTime { self.0 }
/// }
///
/// let clock = Frozen(OffsetDateTime::UNIX_EPOCH);
/// assert_eq!(clock.now(), OffsetDateTime::UNIX_EPOCH);
/// ```
pub trait Clock: Send + Sync {
    /// The current wall-clock instant.
    fn now(&self) -> time::OffsetDateTime;
}
