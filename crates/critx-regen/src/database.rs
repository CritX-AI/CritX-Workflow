//! Supplied-byte relational review for Workflow and CERT (B21).
//!
//! # Consumer contract
//!
//! Select an exact native schema [`ArtifactRef`] and its immutable bytes, and the
//! complete ordered [`DbTableArtifact`] population with each table's immutable
//! typed-text bytes. Obtain these records from the selected native manifest;
//! filenames, extensions, equal digests and the first table are not selectors.
//! The schema and every table retain their full original artifact references.
//! [`DatabaseStream::acquire`] consumes ReGen's actual schema/row codecs, checks
//! all byte bindings and the complete schema/table population before returning
//! a visitor capability. It never repairs, truncates, coerces or executes data.
//!
//! CERT's input-manifest/config join must explicitly bind (1) the schema
//! occurrence/reference and supplied file bytes, (2) every native table record
//! and supplied stream occurrence/file bytes in schema order, (3) effective
//! native DB limits, and (4) its cancellation source. A missing file/mapping,
//! unsupported profile or failed acquisition is an input error, not a successful
//! empty observation. File opening, disposable real-DB capture and the explicit
//! CLI selection belong to the native consumer, not this pure module. Keep the
//! original manifest, schema, streams and receipt bytes/digests in the report's
//! source inventory; do not synthesize a capture receipt from codec success.
//! Bind the compiled native codec's source/package identity and exact
//! `regen_db::provider::SPECIFICATION_BYTES`, `PROFILES_BYTES` and
//! `regen_core::COMMON_SCHEMA_BYTES` in the consumer's evidence inventory.
//! These are shipped bytes, not resources to fetch. Retain their original
//! hashes separately from any CERT digest-prefix/display projection.
//! Before file allocation, the consumer must admit aggregate declared lengths
//! against the same input ceiling, bound each read to its declared length plus
//! an EOF probe, and reject short/overlong sources. Unbounded file reads followed
//! by this module's checks are not a bounded acquisition path.
//!
//! # Typed review and reporting
//!
//! Visit rows only after acquisition succeeds. Each [`RowOccurrence`] lends the
//! native [`DbRow`], its exact LF-terminated source bytes and zero-based byte,
//! stream/table and row coordinates. Cell position is the frozen column ordinal;
//! SQL NULL is `DbCell::V0`, never an absent cell. Numeric strings/coefficients,
//! decimal scale, IEEE bits, text, binary base64 and JSON/JSONB stay native types.
//! Native [`TableDigest`] records include empty tables, duplicate multiplicity
//! and declared NaN-payload loss. Do not turn these observations into a new JSON
//! value model or recompute an alleged native outcome from displayed values.
//!
//! Acquisition validates without dispatching a visitor, including malformed
//! suffixes and later tables. Visiting then decodes the immutable borrowed bytes
//! a second time to lend native typed rows without retaining a database in RAM.
//! The caller must stage visitor output until `visit` returns `Ok`: cancellation,
//! deadline and visitor errors can still interrupt a visit. Native error codes
//! and dispositions propagate unchanged. A failed visit is not a partial pass.
//!
//! Bounds cover aggregate supplied bytes/rows, complete table/column populations,
//! bounded schema storage and native per-row/cell/depth/work/deadline limits.
//! Supplied bytes remain caller-owned; only schema metadata and table digests
//! persist here, with one native row live at a time. No filesystem, SQL, network,
//! credentials, discovery, imports, spool or state mutation are used.
//!
//! This seam establishes local schema-bound codec validity only, not sealed
//! package/receipt closure, capture consistency, database truth, equivalence,
//! qualification, domain acceptance or external authority. Native DB acquisition,
//! Git/index and import obligations remain with their native owners.
//!
//! # Check the consumer
//!
//! Run `cargo test --locked -p critx-regen --features database --lib database::tests`
//! and exercise CERT's supplied-schema and stream selection with disposable
//! native captures. Required consumer cases: empty tables and
//! duplicates; int beyond JSON precision/decimal scale/NULL/false/zero/empty;
//! schema/profile/count/hash tamper, wrong order and truncated/mixed streams;
//! cancellation/aggregate bounds; inert SQL-looking text; native signed-zero,
//! NaN loss and JSON-vs-JSONB fidelity. Preserve original receipts and separate
//! observed consumer results from unexecuted capture/import/Git obligations.

use regen_core::{
    Cancellation,
    contracts::{ArtifactRef, DbRow, DbTableArtifact},
};
use regen_db::{
    Budget, Limits, Result,
    codec::{self, TableDigest},
    invalid, limit,
    schema::Schema,
};
use std::io::{BufReader, Cursor};

/// One exact caller-owned artifact occurrence, not a filesystem capability.
#[derive(Clone, Copy)]
pub struct SuppliedArtifact<'a> {
    pub reference: &'a ArtifactRef<'a>,
    pub bytes: &'a [u8],
}

/// The frozen native table record and its exact caller-owned stream bytes.
/// An empty table has zero bytes and an explicit record with `rows == 0`.
pub struct SuppliedTable<'a> {
    pub binding: &'a DbTableArtifact<'a>,
    pub bytes: &'a [u8],
}

/// A row occurrence is a temporary native view, not an owned generic value IR.
/// All coordinates are zero-based; the source range is half-open and includes LF.
pub struct RowOccurrence<'a> {
    pub schema: SuppliedArtifact<'a>,
    pub table: &'a DbTableArtifact<'a>,
    /// Also the table ordinal in the complete canonical schema population.
    pub stream_ordinal: usize,
    pub row_ordinal: u64,
    pub byte_offset: u64,
    pub encoded_row: &'a [u8],
    /// Cell slice index is the exact schema column ordinal, including NULLs.
    pub row: &'a DbRow<'a>,
}

/// An acquired immutable complete schema/table population. Construction is
/// private so a visitor cannot observe an invalid prefix as accepted input.
pub struct DatabaseStream<'a> {
    supplied_schema: SuppliedArtifact<'a>,
    tables: &'a [SuppliedTable<'a>],
    schema: Schema,
    digests: Vec<TableDigest>,
    budget: Budget<'a>,
}

fn exact_bytes(input: SuppliedArtifact<'_>, budget: &Budget<'_>) -> Result<()> {
    regen_core::validate_artifact(input.reference)?;
    if input.bytes.len() as u64 != input.reference.bytes {
        return Err(invalid(
            "inconsistent_snapshot",
            "supplied artifact length mismatch",
        ));
    }
    let mut hash = regen_core::StreamHasher::new();
    for chunk in input
        .bytes
        .chunks(budget.limits.frame_bytes.min(8192) as usize)
    {
        budget.check()?;
        hash.update(chunk);
    }
    if hash.finish() != input.reference.sha256.0 {
        return Err(invalid(
            "inconsistent_snapshot",
            "supplied artifact digest mismatch",
        ));
    }
    Ok(())
}

fn profile(reference: &ArtifactRef<'_>, id: &str, media_type: &str) -> Result<()> {
    if reference.media_type != media_type
        || reference.profile.id.0 != id
        || reference.profile.version.0 != "1.0.0"
        || reference.profile.sha256.0 != regen_core::sha256(regen_db::provider::PROFILES_BYTES)
    {
        return Err(invalid(
            "canonicalization_mismatch",
            "exact native DB media/profile binding required",
        ));
    }
    Ok(())
}

impl<'a> DatabaseStream<'a> {
    /// Validate a complete immutable population before lending any native row.
    /// `limits` must already be the consumer's host/policy minima. ReGen further
    /// rejects limits above its frozen ceilings; no permissive local override.
    pub fn acquire(
        schema: SuppliedArtifact<'a>,
        tables: &'a [SuppliedTable<'a>],
        limits: Limits,
        cancellation: &'a dyn Cancellation,
    ) -> Result<Self> {
        let budget = Budget::new(limits, cancellation)?;
        budget.check()?;
        if tables.len() as u64 > limits.tables
            || (tables.len() as u64)
                .checked_add(1)
                .is_none_or(|n| n > limits.artifacts)
            || schema.bytes.len() as u64 > limits.schema_bytes
        {
            return Err(limit());
        }
        // Admit aggregate declared AND supplied bytes before hashing or parsing.
        // A borrowed large input is not permission for unbounded streaming work.
        let mut actual_bytes = schema.bytes.len() as u64;
        let mut declared_bytes = schema.reference.bytes;
        let mut declared_rows = 0u64;
        for table in tables {
            budget.check()?;
            actual_bytes = actual_bytes
                .checked_add(table.bytes.len() as u64)
                .ok_or_else(limit)?;
            declared_bytes = declared_bytes
                .checked_add(table.binding.artifact.bytes)
                .ok_or_else(limit)?;
            declared_rows = declared_rows
                .checked_add(table.binding.rows)
                .ok_or_else(limit)?;
        }
        if actual_bytes > limits.input_resource_bytes
            || declared_bytes > limits.input_resource_bytes
            || declared_rows > limits.rows
        {
            return Err(limit());
        }
        exact_bytes(schema, &budget)?;
        let decoded = Schema::decode(schema.bytes, &budget, true)?;
        profile(schema.reference, decoded.profile()?, "application/json")?;
        if schema.reference.role.0 != "schema" || decoded.tables()?.len() != tables.len() {
            return Err(invalid(
                "inconsistent_snapshot",
                "complete schema/table population required",
            ));
        }
        // Reserve the bounded digest/identity metadata before its allocation;
        // the result vector never owns rows.
        let metadata_bytes = decoded
            .value
            .memory_bytes()
            .checked_add((tables.len() as u64).checked_mul(1024).ok_or_else(limit)?)
            .ok_or_else(limit)?;
        let budget = budget.with_reserved(metadata_bytes)?;
        let mut digests = Vec::new();
        digests
            .try_reserve_exact(tables.len())
            .map_err(|_| limit())?;
        let mut observed_rows = 0u64;
        for (ordinal, (supplied, table)) in tables.iter().zip(decoded.tables()?).enumerate() {
            budget.check()?;
            let binding = supplied.binding;
            let artifact = binding.artifact;
            if binding.id.0 != table.get("id")?.as_str()?
                || binding.schema_name.0 != table.get("schema_name")?.as_str()?
                || binding.table_name.0 != table.get("table_name")?.as_str()?
                || artifact.role.0 != binding.id.0
            {
                return Err(invalid(
                    "inconsistent_snapshot",
                    "ordered native table/schema binding mismatch",
                ));
            }
            if artifact.id.0 == schema.reference.id.0
                || tables[..ordinal]
                    .iter()
                    .any(|old| old.binding.artifact.id.0 == artifact.id.0)
            {
                return Err(invalid(
                    "duplicate_identity",
                    "duplicate supplied artifact occurrence",
                ));
            }
            profile(artifact, regen_db::LAYOUT, "application/x-ndjson")?;
            regen_core::validate_artifact(artifact)?;
            if supplied.bytes.len() as u64 != artifact.bytes {
                return Err(invalid(
                    "inconsistent_snapshot",
                    "supplied stream length mismatch",
                ));
            }
            let mut local_rows = 0u64;
            // Use the native borrowed path even during acquisition so every cell
            // must be lendable through the actual frozen SDK before admission.
            let digest = codec::decode_borrowed_table(
                &mut BufReader::with_capacity(
                    limits.frame_bytes.min(8192) as usize,
                    Cursor::new(supplied.bytes),
                ),
                table,
                decoded.profile()?,
                &budget,
                |_| {
                    local_rows = local_rows.checked_add(1).ok_or_else(limit)?;
                    observed_rows = observed_rows.checked_add(1).ok_or_else(limit)?;
                    if local_rows > binding.rows || observed_rows > limits.rows {
                        return Err(invalid(
                            "inconsistent_snapshot",
                            "stream row count exceeds declared population",
                        ));
                    }
                    Ok(())
                },
            )?;
            if digest.rows != binding.rows
                || digest.bytes != artifact.bytes
                || digest.sha256 != artifact.sha256.0
            {
                return Err(invalid(
                    "inconsistent_snapshot",
                    "native stream/count/artifact binding mismatch",
                ));
            }
            digests.push(digest);
        }
        budget.check()?;
        Ok(Self {
            supplied_schema: schema,
            tables,
            schema: decoded,
            digests,
            budget,
        })
    }

    pub fn schema(&self) -> SuppliedArtifact<'a> {
        self.supplied_schema
    }

    /// Exact native observations in schema order, including zero-row tables.
    pub fn table_digests(&self) -> &[TableDigest] {
        &self.digests
    }

    pub fn table_binding(&self, ordinal: usize) -> Option<&DbTableArtifact<'a>> {
        self.tables.get(ordinal).map(|table| table.binding)
    }

    /// Lend one bounded native row at a time. The acquisition deadline and
    /// cancellation continue to apply. Stage output until the complete visit
    /// succeeds; callback failure is propagated without retry or substitution.
    pub fn visit(&self, mut consume: impl FnMut(RowOccurrence<'_>) -> Result<()>) -> Result<()> {
        self.budget.check()?;
        for (stream_ordinal, (supplied, table)) in
            self.tables.iter().zip(self.schema.tables()?).enumerate()
        {
            let mut offset = 0usize;
            let mut row_ordinal = 0u64;
            codec::decode_borrowed_table(
                &mut BufReader::with_capacity(
                    self.budget.limits.frame_bytes.min(8192) as usize,
                    Cursor::new(supplied.bytes),
                ),
                table,
                self.schema.profile()?,
                &self.budget,
                |row| {
                    // Native decoding has already admitted this exact canonical
                    // record. Find its source extent without serializing cells.
                    let length = supplied.bytes[offset..]
                        .iter()
                        .position(|b| *b == b'\n')
                        .and_then(|n| n.checked_add(1))
                        .ok_or_else(|| {
                            invalid("canonicalization_mismatch", "missing admitted row extent")
                        })?;
                    let end = offset.checked_add(length).ok_or_else(limit)?;
                    consume(RowOccurrence {
                        schema: self.supplied_schema,
                        table: supplied.binding,
                        stream_ordinal,
                        row_ordinal,
                        byte_offset: offset as u64,
                        encoded_row: &supplied.bytes[offset..end],
                        row,
                    })?;
                    offset = end;
                    row_ordinal = row_ordinal.checked_add(1).ok_or_else(limit)?;
                    Ok(())
                },
            )?;
        }
        self.budget.check()
    }
}

/// A native typed occurrence from a supplied reader. Its half-open byte range
/// binds the original stream artifact; no encoded row or table is copied out.
pub struct StreamRowOccurrence<'a> {
    pub schema: SuppliedArtifact<'a>,
    pub table: &'a DbTableArtifact<'a>,
    pub stream_ordinal: usize,
    pub row_ordinal: u64,
    pub byte_offset: u64,
    pub encoded_bytes: u64,
    pub row: &'a DbRow<'a>,
}

/// Bounded reader counterpart to [`DatabaseStream`]. The reader is an explicit
/// supplied capability, never an ambient file/database resolver. Every pass
/// reads actual bytes through native `ArtifactStream`, including EOF/digest
/// checks. Reader-backed bytes may change between passes: visitor output MUST
/// stay staged until the entire visit succeeds.
pub struct ReaderDatabaseStream<'a> {
    supplied_schema: SuppliedArtifact<'a>,
    tables: &'a [&'a DbTableArtifact<'a>],
    reader: &'a dyn regen_core::ArtifactReader,
    schema: Schema,
    digests: Vec<TableDigest>,
    budget: Budget<'a>,
}

struct Counted<'a, R> {
    inner: R,
    consumed: &'a std::cell::Cell<u64>,
}
impl<R: std::io::BufRead> std::io::Read for Counted<'_, R> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        let count = self.inner.read(bytes)?;
        self.consumed.set(self.consumed.get() + count as u64);
        Ok(count)
    }
}
impl<R: std::io::BufRead> std::io::BufRead for Counted<'_, R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.inner.fill_buf()
    }
    fn consume(&mut self, count: usize) {
        self.inner.consume(count);
        self.consumed.set(self.consumed.get() + count as u64);
    }
}

impl<'a> ReaderDatabaseStream<'a> {
    pub fn acquire(
        schema: SuppliedArtifact<'a>,
        tables: &'a [&'a DbTableArtifact<'a>],
        reader: &'a dyn regen_core::ArtifactReader,
        limits: Limits,
        cancellation: &'a dyn Cancellation,
    ) -> Result<Self> {
        Self::acquire_with_budget(schema, tables, reader, Budget::new(limits, cancellation)?)
    }

    /// Continue an existing native budget, including its original deadline and
    /// metadata reservations. This does not reset work limits between stages.
    pub fn acquire_with_budget(
        schema: SuppliedArtifact<'a>,
        tables: &'a [&'a DbTableArtifact<'a>],
        reader: &'a dyn regen_core::ArtifactReader,
        budget: Budget<'a>,
    ) -> Result<Self> {
        let limits = budget.limits;
        budget.check()?;
        if tables.len() as u64 > limits.tables
            || (tables.len() as u64)
                .checked_add(1)
                .is_none_or(|n| n > limits.artifacts)
            || schema.bytes.len() as u64 > limits.schema_bytes
        {
            return Err(limit());
        }
        let mut bytes = schema.reference.bytes;
        let mut rows = 0u64;
        for table in tables {
            budget.check()?;
            regen_core::validate_artifact(table.artifact)?;
            bytes = bytes.checked_add(table.artifact.bytes).ok_or_else(limit)?;
            rows = rows.checked_add(table.rows).ok_or_else(limit)?;
        }
        if bytes > limits.input_resource_bytes || rows > limits.rows {
            return Err(limit());
        }
        exact_bytes(schema, &budget)?;
        let decoded = Schema::decode(schema.bytes, &budget, true)?;
        profile(schema.reference, decoded.profile()?, "application/json")?;
        if schema.reference.role.0 != "schema" || decoded.tables()?.len() != tables.len() {
            return Err(invalid(
                "inconsistent_snapshot",
                "complete schema/table population required",
            ));
        }
        let reserved = decoded
            .value
            .memory_bytes()
            .checked_add((tables.len() as u64).checked_mul(1024).ok_or_else(limit)?)
            .ok_or_else(limit)?;
        let budget = budget.with_reserved(reserved)?;
        let mut digests = Vec::new();
        digests
            .try_reserve_exact(tables.len())
            .map_err(|_| limit())?;
        for (ordinal, (binding, table)) in tables.iter().zip(decoded.tables()?).enumerate() {
            budget.check()?;
            if binding.id.0 != table.get("id")?.as_str()?
                || binding.schema_name.0 != table.get("schema_name")?.as_str()?
                || binding.table_name.0 != table.get("table_name")?.as_str()?
                || binding.artifact.role.0 != binding.id.0
            {
                return Err(invalid(
                    "inconsistent_snapshot",
                    "ordered native table/schema binding mismatch",
                ));
            }
            if binding.artifact.id.0 == schema.reference.id.0
                || tables[..ordinal]
                    .iter()
                    .any(|old| old.artifact.id.0 == binding.artifact.id.0)
            {
                return Err(invalid(
                    "duplicate_identity",
                    "duplicate supplied artifact occurrence",
                ));
            }
            profile(binding.artifact, regen_db::LAYOUT, "application/x-ndjson")?;
            let stream = codec::ArtifactStream::new(reader, binding.artifact, &budget)?;
            let mut buffered =
                BufReader::with_capacity(limits.frame_bytes.min(8192) as usize, stream);
            let digest = codec::decode_borrowed_table(
                &mut buffered,
                table,
                decoded.profile()?,
                &budget,
                |_| Ok(()),
            )?;
            buffered.get_mut().finish()?;
            if digest.rows != binding.rows
                || digest.bytes != binding.artifact.bytes
                || digest.sha256 != binding.artifact.sha256.0
            {
                return Err(invalid(
                    "inconsistent_snapshot",
                    "native stream/count/artifact binding mismatch",
                ));
            }
            digests.push(digest);
        }
        budget.check()?;
        Ok(Self {
            supplied_schema: schema,
            tables,
            reader,
            schema: decoded,
            digests,
            budget,
        })
    }

    pub fn table_digests(&self) -> &[TableDigest] {
        &self.digests
    }

    pub fn visit(
        &self,
        mut consume: impl FnMut(StreamRowOccurrence<'_>) -> Result<()>,
    ) -> Result<()> {
        self.budget.check()?;
        for (stream_ordinal, (binding, table)) in
            self.tables.iter().zip(self.schema.tables()?).enumerate()
        {
            let stream = codec::ArtifactStream::new(self.reader, binding.artifact, &self.budget)?;
            let buffered =
                BufReader::with_capacity(self.budget.limits.frame_bytes.min(8192) as usize, stream);
            let consumed = std::cell::Cell::new(0);
            let mut counted = Counted {
                inner: buffered,
                consumed: &consumed,
            };
            let mut offset = 0u64;
            let mut row_ordinal = 0u64;
            let digest = codec::decode_borrowed_table(
                &mut counted,
                table,
                self.schema.profile()?,
                &self.budget,
                |row| {
                    let end = consumed.get();
                    consume(StreamRowOccurrence {
                        schema: self.supplied_schema,
                        table: binding,
                        stream_ordinal,
                        row_ordinal,
                        byte_offset: offset,
                        encoded_bytes: end.checked_sub(offset).ok_or_else(limit)?,
                        row,
                    })?;
                    offset = end;
                    row_ordinal = row_ordinal.checked_add(1).ok_or_else(limit)?;
                    Ok(())
                },
            )?;
            counted.inner.get_mut().finish()?;
            if digest != self.digests[stream_ordinal] {
                return Err(invalid(
                    "inconsistent_snapshot",
                    "supplied reader changed after acquisition",
                ));
            }
        }
        self.budget.check()
    }
}

#[cfg(test)]
#[path = "database_tests.rs"]
mod tests;
