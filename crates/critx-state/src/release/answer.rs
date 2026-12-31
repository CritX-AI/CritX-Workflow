use super::{Coverage, Held, Outcome, RoundCapture, Target};
use crate::{Error, Result};
use critx_protocol::{AnswerChannel, Permission, Record, ReleaseAuthorizationV2};
use critx_wire::{Bytes, Digest, Limits, RecordRef, canonical_json_bytes};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SheetRow {
    pub target: Target,
    pub entries: Vec<Bytes>,
    /// Shown for a write that may or may not have arrived, copied from the round's capture.
    /// An allowing answer to this row permits one new attempt of the same write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<Held>,
}

/// The exact sheet shown by the recorder. Its head binds the description and operator bindings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sheet {
    pub round: String,
    pub head: Digest,
    pub number: u64,
    pub decision: RecordRef,
    pub rows: BTreeMap<String, SheetRow>,
}
impl Sheet {
    /// # Errors
    /// Returns an encoding error if the sheet cannot be bound.
    pub fn digest(&self) -> Result<Digest> {
        Ok(Digest::from_bytes(&canonical_json_bytes(self)?))
    }
    /// Check new admissions under the round lock. Historical answers replay by their original rules.
    /// # Errors
    /// Refuses the whole sheet if even an unselected write has since settled.
    pub fn check_partition(&self, round: &RoundCapture) -> Result<()> {
        round.check_following_decision(&self.decision)?;
        for id in round.membership.steps.keys() {
            let proposed = round
                .write_row(id)
                .is_some_and(|row| row.settlement.is_none());
            if self.rows.contains_key(id) != proposed {
                return Err(Error::StaleHead);
            }
        }
        Ok(())
    }
}
impl RoundCapture {
    #[must_use]
    pub fn coverage(&self, step: &str, now: u64) -> Option<&Coverage> {
        self.answers.get(step).filter(|a| {
            self.closure.is_none()
                && a.head == self.head
                && a.allow
                && a.expires_ms.is_none_or(|end| now < end)
        })
    }

    /// Answers are ordered by when the owner gave them, not by arrival or recording: the time the
    /// owner spoke for a conversation answer, the answer time for a terminal or session answer.
    /// An answer not later than the current answer for any row it selects is refused whole.
    fn later(&self, a: &ReleaseAuthorizationV2) -> Result<i64> {
        let given = match a.channel {
            AnswerChannel::Conversation => a.said_at.as_ref().ok_or(Error::Invalid(
                "a conversation answer needs the time the owner spoke",
            ))?,
            AnswerChannel::Terminal | AnswerChannel::LocalSession => &a.answered_at,
        };
        let answered = i64::try_from(critx_wire::parse_utc_micros(given.as_str(), "owner time")?)
            .map_err(|_overflow| Error::Invalid("answer time is out of range"))?;
        if a.members.iter().any(|member| {
            self.owner_time_us
                .get(member.step.as_str())
                .is_some_and(|current| answered <= *current)
        }) {
            return Err(Error::Invalid(
                "answer is not later than the current answer for a selected row; show the current sheet and ask again",
            ));
        }
        Ok(answered)
    }

    fn rows_match(&self, sheet: &Sheet, a: &ReleaseAuthorizationV2) -> Result<()> {
        for member in &a.members {
            let row = sheet.rows.get(member.step.as_str()).ok_or(Error::Invalid(
                "answer selects a row the sheet does not show",
            ))?;
            if row.target.authority != a.authority || row.entries != member.entries {
                return Err(Error::Invalid(
                    "answer's authority or entries differ from the sheet row",
                ));
            }
        }
        // A sheet is current only if it shows as held exactly the writes the journal holds, each
        // for the claim the journal holds. Its readings are shown, not compared: a new reading
        // with the same finding leaves it current. Otherwise the answer is refused as stale and
        // the recorder shows the current sheet.
        let shown = |id: &str| {
            sheet
                .rows
                .get(id)
                .and_then(|row| row.held.as_ref())
                .map(|h| h.fence)
        };
        if sheet
            .rows
            .keys()
            .chain(self.held.keys())
            .any(|id| shown(id) != self.held.get(id).map(|h| h.fence))
        {
            return Err(Error::StaleHead);
        }
        Ok(())
    }

    pub(super) fn record_answer(&mut self, sheet: &Sheet, raw: &str) -> Result<()> {
        let Record::ReleaseAuthorizationV2(a) = critx_protocol::decode(
            ReleaseAuthorizationV2::FORMAT,
            raw.as_bytes(),
            &Limits::default(),
        )?
        else {
            return Err(Error::Invalid(
                "supply a critx.release-authorization/2 record",
            ));
        };
        let m = &self.membership;
        let digest = sheet.digest()?;
        if self
            .preparation
            .as_ref()
            .is_none_or(|o| o.outcome != Outcome::Prepared)
            || sheet.head != self.head
            || sheet.round != m.round
            || a.round.as_str() != m.round
            || a.environment.kind.as_str() != m.environment
            || a.environment.binding != m.bindings
            || a.description.key != m.description.key
            || a.description.byte_len != m.description.byte_len
            || a.description.sha256 != m.description.sha256
            || a.decision != sheet.decision
            || a.sheet.number.get() != sheet.number
            || a.sheet.sha256.to_artifact_digest() != digest
            || self
                .sheet
                .as_ref()
                .is_some_and(|(n, d)| sheet.number < *n || sheet.number == *n && d != &digest)
            || sheet.rows.iter().any(|(id, row)| {
                m.steps.get(id).and_then(|s| s.target.as_ref()) != Some(&row.target)
            })
        {
            return Err(Error::Invalid(
                "answer does not match the current release sheet",
            ));
        }
        self.rows_match(sheet, &a)?;
        let expires_ms = a
            .expires
            .as_ref()
            .map(|end| {
                let micros = critx_wire::parse_utc_micros(end.as_str(), "expires")?;
                // The dispatch clock has millisecond resolution. Do not extend a fractional expiry.
                u64::try_from(micros.max(0) / 1000)
                    .map_err(|_overflow| Error::Invalid("answer expiry is out of range"))
            })
            .transpose()?;
        if self.answer_ids.contains(&a.id) {
            return Err(Error::RequestConflict);
        }
        let answered = self.later(&a)?;
        self.answer_ids.insert(a.id.clone());
        let decision = a.decision.sha256.to_artifact_digest();
        self.answers.retain(|step, old| {
            old.decision == decision
                && sheet
                    .rows
                    .get(step)
                    .is_some_and(|row| row.target == old.target && row.entries == old.entries)
        });
        let answer = Digest::from_bytes(raw.as_bytes());
        for member in a.members {
            let step = member.step.as_str();
            let row = sheet.rows.get(step).ok_or(Error::Invalid(
                "answer selects a row the sheet does not show",
            ))?;
            self.owner_time_us.insert(step.into(), answered);
            // Only an allow of a row shown releasable that is releasable now, of a write with an
            // attempt left, releases one new attempt; an allow of any other row is recorded and
            // releases nothing (`Held.budget_used` says why). Any other answer to the row voids an
            // earlier release.
            let releasable_now = self.held.get(step).is_some_and(|h| h.releasable);
            if let Some(state) = self.steps.get_mut(step) {
                let releasable_now = releasable_now && state.attempts < super::ATTEMPTS;
                state.released = row
                    .held
                    .as_ref()
                    .filter(|shown| {
                        a.answer == Permission::Allow && shown.releasable && releasable_now
                    })
                    .map(|shown| shown.fence);
            }
            self.answers.insert(
                step.into(),
                Coverage {
                    answer: answer.clone(),
                    decision: decision.clone(),
                    sheet: digest.clone(),
                    sheet_number: sheet.number,
                    round: m.round.clone(),
                    head: self.head.clone(),
                    environment: m.bindings.clone(),
                    step: step.into(),
                    target: row.target.clone(),
                    entries: member.entries,
                    allow: a.answer == Permission::Allow,
                    expires_ms,
                },
            );
        }
        self.sheet = Some((sheet.number, digest));
        Ok(())
    }
}
