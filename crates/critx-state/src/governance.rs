//! Host identity is a native trust boundary. Artifact fields never construct handles.
use crate::records::*;
use crate::{Error, Result};
use critx_wire::{Digest, canonical_json_bytes};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, RwLock},
};

#[derive(Debug, Clone)]
struct Enrollment {
    human: Option<String>,
    expires: u64,
    generation: u64,
    revoked: bool,
}
/// Owned by an authenticated host adapter. No serde implementation is intentional.
/// `enroll` and `authenticate` attest facts verified by that host, not by this crate.
#[derive(Debug, Clone, Default)]
pub struct HostTrust {
    entries: Arc<RwLock<BTreeMap<String, Enrollment>>>,
}
#[derive(Debug, Clone)]
pub struct AuthenticatedPrincipal {
    trust: Arc<RwLock<BTreeMap<String, Enrollment>>>,
    principal: String,
    human: Option<String>,
    credential_generation: u64,
    expires: u64,
    policy_generation: u64,
    entity_generation: u64,
}
impl HostTrust {
    pub fn enroll(
        &self,
        principal: &str,
        human: Option<&str>,
        expires: u64,
        generation: u64,
    ) -> Result<()> {
        id(principal)?;
        if let Some(h) = human {
            id(h)?;
        }
        let mut entries = self.entries.write().map_err(|_| Error::Indeterminate)?;
        if entries.len() >= MAX_ENTITIES && !entries.contains_key(principal) {
            return Err(Error::Invalid("enrollment bound"));
        }
        if let Some(old) = entries.get(principal)
            && (generation <= old.generation || old.human.as_deref() != human)
        {
            return Err(Error::Invalid("enrollment correlation/generation"));
        }
        entries.insert(
            principal.into(),
            Enrollment {
                human: human.map(str::to_owned),
                expires,
                generation,
                revoked: false,
            },
        );
        Ok(())
    }
    pub fn revoke(&self, principal: &str) -> Result<()> {
        self.entries
            .write()
            .map_err(|_| Error::Indeterminate)?
            .get_mut(principal)
            .ok_or(Error::Denied)?
            .revoked = true;
        Ok(())
    }
    /// Called only after the host verifies the actual credential/session and audience.
    pub fn authenticate(
        &self,
        principal: &str,
        generation: u64,
        now: u64,
        policy_generation: u64,
        entity_generation: u64,
    ) -> Result<AuthenticatedPrincipal> {
        let entries = self.entries.read().map_err(|_| Error::Indeterminate)?;
        let e = entries.get(principal).ok_or(Error::Denied)?;
        if e.revoked || e.generation != generation || now >= e.expires {
            return Err(Error::Denied);
        }
        Ok(AuthenticatedPrincipal {
            trust: self.entries.clone(),
            principal: principal.into(),
            human: e.human.clone(),
            credential_generation: generation,
            expires: e.expires,
            policy_generation,
            entity_generation,
        })
    }
    /// Separately verified human authority for one exact domain acceptance or
    /// external operation. Authentication/ownership alone must never call this.
    pub fn attest_authority(
        &self,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        scope: Scope,
        validity: Validity,
        now: u64,
    ) -> Result<HostAuthority> {
        g.check_host(self, actor, now)?;
        validity.validate()?;
        scope.validate()?;
        if actor.human.is_none()
            || !validity.current(now)
            || scope.mission != g.mission.id
            || !matches!(
                scope.action,
                Action::DomainAccept
                    | Action::ExternalOperation
                    | Action::RequestExecution
                    | Action::Disclose
            )
        {
            return Err(Error::Denied);
        }
        Ok(HostAuthority {
            actor: actor.clone(),
            scope,
            validity,
        })
    }
}
impl AuthenticatedPrincipal {
    pub fn principal(&self) -> &str {
        &self.principal
    }
    fn current(&self, trust: &HostTrust, mission: &Mission, now: u64) -> Result<()> {
        if !Arc::ptr_eq(&self.trust, &trust.entries) {
            return Err(Error::Denied);
        }
        if self.policy_generation != mission.policy_generation
            || self.entity_generation != mission.entity_generation
        {
            return Err(Error::StaleAuthorization);
        }
        let entries = self.trust.read().map_err(|_| Error::Indeterminate)?;
        let e = entries.get(&self.principal).ok_or(Error::Denied)?;
        if e.revoked
            || e.generation != self.credential_generation
            || now >= e.expires
            || now >= self.expires
            || e.human != self.human
        {
            return Err(Error::Denied);
        }
        let p = mission
            .principals
            .get(&self.principal)
            .ok_or(Error::Denied)?;
        if !p.active || p.human != self.human {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
/// A checked exact scope. It is not deserializable, transferable artifact authority.
#[derive(Debug, Clone)]
pub struct Capability {
    actor: AuthenticatedPrincipal,
    scope: Scope,
    binding: Digest,
    admitted_at: u64,
}
impl Capability {
    pub fn binding(&self) -> &Digest {
        &self.binding
    }
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
    pub fn principal(&self) -> &str {
        self.actor.principal()
    }
    /// Projection of a native host handle, not a transferable authentication proof.
    pub fn observation(&self, issuer: &str) -> Result<crate::runtime::ActorObservation> {
        id(issuer)?;
        Ok(crate::runtime::ActorObservation {
            principal: self.actor.principal.clone(),
            issuer: issuer.into(),
            authentication_binding: Digest::from_bytes(&canonical_json_bytes(&(
                "critx-host-credential/1",
                &self.actor.principal,
                &self.actor.human,
                self.actor.credential_generation,
                self.actor.expires,
            ))?),
            authority_binding: self.binding.clone(),
            policy_generation: self.actor.policy_generation,
        })
    }
}
#[derive(Debug)]
pub struct HostAuthority {
    actor: AuthenticatedPrincipal,
    scope: Scope,
    validity: Validity,
}
#[derive(Debug)]
pub struct Governance {
    mission: Mission,
    trust: HostTrust,
}
impl Governance {
    pub(crate) fn check_host(
        &self,
        trust: &HostTrust,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<()> {
        if !Arc::ptr_eq(&self.trust.entries, &trust.entries) {
            return Err(Error::Denied);
        }
        actor.current(&self.trust, &self.mission, now)
    }
    /// Record separately attested authority as a direct, exact, native grant.
    pub fn issue_authority_grant(
        &mut self,
        authority: &HostAuthority,
        grant_id: &str,
        subject: Subject,
        now: u64,
    ) -> Result<()> {
        authority.actor.current(&self.trust, &self.mission, now)?;
        if !authority.validity.current(now) || self.mission.grants.contains_key(grant_id) {
            return Err(Error::Denied);
        }
        id(grant_id)?;
        let mut n = self.next(true)?;
        n.grants.insert(
            grant_id.into(),
            Grant {
                id: grant_id.into(),
                issuer: authority.actor.principal.clone(),
                subject,
                scope: authority.scope.clone(),
                effect: Effect::Allow,
                validity: authority.validity.clone(),
                policy_generation: n.policy_generation,
                entity_generation: n.entity_generation,
            },
        );
        n.validate_at(now, cfg!(feature = "multi-user"))?;
        self.mission = n;
        Ok(())
    }
    pub fn initialize(
        id_value: &str,
        owner: &AuthenticatedPrincipal,
        trust: HostTrust,
        now: u64,
    ) -> Result<Self> {
        id(id_value)?;
        let human = owner.human.clone().ok_or(Error::Denied)?;
        let p = Principal {
            id: owner.principal.clone(),
            kind: PrincipalKind::Human,
            human: Some(human),
            active: true,
            generation: 1,
        };
        let m = Membership {
            principal: p.id.clone(),
            roles: BTreeSet::from(["owner".into()]),
            validity: Validity {
                not_before: now,
                expires: u64::MAX,
                revoked: false,
            },
        };
        let mission = Mission {
            format: STATE_SCHEMA_ID.into(),
            id: id_value.into(),
            revision: 1,
            team: false,
            policy_generation: owner.policy_generation,
            entity_generation: owner.entity_generation,
            principals: BTreeMap::from([(p.id.clone(), p)]),
            roles: BTreeMap::from([(
                "owner".into(),
                Role {
                    id: "owner".into(),
                    generation: 1,
                },
            )]),
            memberships: BTreeMap::from([(m.principal.clone(), m)]),
            grants: BTreeMap::new(),
            gates: BTreeMap::new(),
        };
        owner.current(&trust, &mission, now)?;
        mission.validate_at(now, cfg!(feature = "multi-user"))?;
        Ok(Self { mission, trust })
    }
    /// Host accepts a previously authenticated committed state, not arbitrary Git JSON.
    pub fn from_committed(mission: Mission, trust: HostTrust, now: u64) -> Result<Self> {
        mission.validate_at(now, cfg!(feature = "multi-user"))?;
        Ok(Self { mission, trust })
    }
    pub fn mission(&self) -> &Mission {
        &self.mission
    }
    fn owner(&self, actor: &AuthenticatedPrincipal, now: u64) -> Result<()> {
        actor.current(&self.trust, &self.mission, now)?;
        if !self.mission.owners(now).any(|p| p.id == actor.principal) {
            return Err(Error::Denied);
        }
        Ok(())
    }
    fn transition(
        &mut self,
        actor: &AuthenticatedPrincipal,
        next: Mission,
        now: u64,
    ) -> Result<()> {
        self.owner(actor, now)?;
        next.validate_at(now, cfg!(feature = "multi-user"))?;
        self.mission = next;
        Ok(())
    }
    fn next(&self, policy: bool) -> Result<Mission> {
        let mut n = self.mission.clone();
        n.revision = n
            .revision
            .checked_add(1)
            .ok_or(Error::Invalid("revision overflow"))?;
        n.entity_generation = n
            .entity_generation
            .checked_add(1)
            .ok_or(Error::Invalid("entity generation overflow"))?;
        if policy {
            n.policy_generation = n
                .policy_generation
                .checked_add(1)
                .ok_or(Error::Invalid("policy generation overflow"))?;
        }
        // The authorized reducer retains unchanged grants in the new exact policy
        // snapshot. Native capabilities/votes still expire by their old binding.
        for grant in n.grants.values_mut() {
            grant.policy_generation = n.policy_generation;
            grant.entity_generation = n.entity_generation;
        }
        for gate in n.gates.values_mut() {
            gate.binding.mission_revision = n.revision;
            gate.binding.policy_generation = n.policy_generation;
            gate.binding.entity_generation = n.entity_generation;
        }
        Ok(n)
    }
    pub fn transfer_owner(
        &mut self,
        actor: &AuthenticatedPrincipal,
        replacement: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<()> {
        self.owner(actor, now)?;
        if !Arc::ptr_eq(&replacement.trust, &self.trust.entries) || replacement.human.is_none() {
            return Err(Error::Denied);
        }
        // Verify replacement credential even before it becomes a mission principal.
        let entries = self
            .trust
            .entries
            .read()
            .map_err(|_| Error::Indeterminate)?;
        let e = entries.get(&replacement.principal).ok_or(Error::Denied)?;
        if e.revoked
            || e.generation != replacement.credential_generation
            || e.human != replacement.human
            || now >= e.expires
            || now >= replacement.expires
            || replacement.policy_generation != self.mission.policy_generation
            || replacement.entity_generation != self.mission.entity_generation
        {
            return Err(Error::Denied);
        }
        drop(entries);
        let mut n = self.next(true)?;
        if !n.team {
            for p in n
                .principals
                .values_mut()
                .filter(|p| p.kind == PrincipalKind::Human)
            {
                p.active = false;
            }
            n.memberships.clear();
        } else if let Some(m) = n.memberships.get_mut(&actor.principal) {
            m.roles.remove("owner");
        }
        n.principals.insert(
            replacement.principal.clone(),
            Principal {
                id: replacement.principal.clone(),
                kind: PrincipalKind::Human,
                human: replacement.human.clone(),
                active: true,
                generation: n.entity_generation,
            },
        );
        let membership = n
            .memberships
            .entry(replacement.principal.clone())
            .or_insert(Membership {
                principal: replacement.principal.clone(),
                roles: BTreeSet::new(),
                validity: Validity {
                    not_before: now,
                    expires: u64::MAX,
                    revoked: false,
                },
            });
        membership.validity = Validity {
            not_before: now,
            expires: u64::MAX,
            revoked: false,
        };
        membership.roles.insert("owner".into());
        self.transition(actor, n, now)
    }
    pub fn enable_team(&mut self, actor: &AuthenticatedPrincipal, now: u64) -> Result<()> {
        if !cfg!(feature = "multi-user") {
            return Err(state_feature());
        }
        let mut n = self.next(true)?;
        n.team = true;
        self.transition(actor, n, now)
    }
    pub fn add_principal(
        &mut self,
        actor: &AuthenticatedPrincipal,
        mut principal: Principal,
        now: u64,
    ) -> Result<()> {
        self.owner(actor, now)?;
        if principal.kind == PrincipalKind::Human && !self.mission.team {
            return Err(state_feature());
        }
        if self.mission.principals.contains_key(&principal.id) {
            return Err(Error::Invalid("existing principal"));
        }
        let entries = self
            .trust
            .entries
            .read()
            .map_err(|_| Error::Indeterminate)?;
        let e = entries.get(&principal.id).ok_or(Error::Denied)?;
        if e.human != principal.human || e.revoked || now >= e.expires {
            return Err(Error::Denied);
        }
        drop(entries);
        let mut n = self.next(true)?;
        principal.generation = n.entity_generation;
        n.principals.insert(principal.id.clone(), principal);
        self.transition(actor, n, now)
    }
    pub fn define_role(
        &mut self,
        actor: &AuthenticatedPrincipal,
        role: &str,
        now: u64,
    ) -> Result<()> {
        if !self.mission.team {
            return Err(state_feature());
        }
        id(role)?;
        let mut n = self.next(true)?;
        if n.roles.contains_key(role) {
            return Err(Error::Invalid(
                "role already defined; permissions are explicit grants",
            ));
        }
        n.roles.insert(
            role.into(),
            Role {
                id: role.into(),
                generation: n.policy_generation,
            },
        );
        self.transition(actor, n, now)
    }
    pub fn set_membership(
        &mut self,
        actor: &AuthenticatedPrincipal,
        membership: Membership,
        now: u64,
    ) -> Result<()> {
        self.owner(actor, now)?;
        if !self.mission.team {
            return Err(state_feature());
        }
        if self.same_human(&actor.principal, &membership.principal) {
            let prior = self.mission.memberships.get(&membership.principal);
            if membership
                .roles
                .iter()
                .any(|role| !prior.is_some_and(|m| m.roles.contains(role)))
            {
                return Err(Error::Invalid("self escalation"));
            }
            let widened_roles = membership.roles.iter().filter(|role| {
                !prior.is_some_and(|m| {
                    m.roles.contains(*role)
                        && !m.validity.revoked
                        && membership.validity.not_before >= m.validity.not_before
                        && membership.validity.expires <= m.validity.expires
                })
            });
            // Reactivating or extending one's granted role is self escalation too.
            if widened_roles.into_iter().any(|role| {
                self.mission.grants.values().any(|grant| {
                    grant.effect == Effect::Allow
                        && !grant.validity.revoked
                        && matches!(&grant.subject, Subject::Role(r) if r == role)
                })
            }) {
                return Err(Error::Invalid("self escalation"));
            }
        }
        let mut n = self.next(true)?;
        n.memberships
            .insert(membership.principal.clone(), membership);
        self.transition(actor, n, now)
    }
    pub fn deactivate(
        &mut self,
        actor: &AuthenticatedPrincipal,
        principal: &str,
        now: u64,
    ) -> Result<()> {
        let mut n = self.next(true)?;
        let p = n
            .principals
            .get_mut(principal)
            .ok_or(Error::Invalid("unknown principal"))?;
        p.active = false;
        p.generation = n.entity_generation;
        self.transition(actor, n, now)
    }
    pub fn remove_principal(
        &mut self,
        actor: &AuthenticatedPrincipal,
        principal: &str,
        now: u64,
    ) -> Result<()> {
        self.owner(actor, now)?;
        let mut n = self.next(true)?;
        n.principals
            .remove(principal)
            .ok_or(Error::Invalid("unknown principal"))?;
        n.memberships.remove(principal);
        n.grants.retain(|_, g| {
            g.issuer != principal && !matches!(&g.subject,Subject::Principal(p) if p==principal)
        });
        n.gates.retain(|_, g| {
            g.author != principal && !selector_mentions(&g.selector, principal, false)
        });
        self.transition(actor, n, now)
    }
    pub fn remove_role(
        &mut self,
        actor: &AuthenticatedPrincipal,
        role: &str,
        now: u64,
    ) -> Result<()> {
        self.owner(actor, now)?;
        if !self.mission.team {
            return Err(state_feature());
        }
        if role == "owner" {
            return Err(Error::Invalid("owner role cannot be removed"));
        }
        let mut n = self.next(true)?;
        n.roles.remove(role).ok_or(Error::Invalid("unknown role"))?;
        for m in n.memberships.values_mut() {
            m.roles.remove(role);
        }
        n.grants
            .retain(|_, g| !matches!(&g.subject,Subject::Role(r) if r==role));
        n.gates
            .retain(|_, g| !selector_mentions(&g.selector, role, true));
        self.transition(actor, n, now)
    }
    pub fn set_gate(
        &mut self,
        actor: &AuthenticatedPrincipal,
        mut gate: Gate,
        now: u64,
    ) -> Result<()> {
        self.owner(actor, now)?;
        gate.selector.validate(self.mission.team, 0)?;
        let mut n = self.next(true)?;
        gate.binding.mission_revision = n.revision;
        gate.binding.policy_generation = n.policy_generation;
        gate.binding.entity_generation = n.entity_generation;
        n.gates.insert(gate.id.clone(), gate);
        self.transition(actor, n, now)
    }
    pub fn issue_grant(
        &mut self,
        actor: &AuthenticatedPrincipal,
        mut grant: Grant,
        now: u64,
    ) -> Result<()> {
        self.owner(actor, now)?;
        if grant.issuer != actor.principal || self.mission.grants.contains_key(&grant.id) {
            return Err(Error::Denied);
        }
        if grant.scope.action == Action::Govern {
            return Err(Error::Invalid("governance uses native ownership"));
        }
        // Owners may delegate request/read/review; external action and domain acceptance
        // require a host-verified, separately scoped authority capability.
        if matches!(
            grant.scope.action,
            Action::ExternalOperation | Action::DomainAccept
        ) {
            return Err(Error::Denied);
        }
        if grant.effect == Effect::Allow
            && self.mission.principals.values().any(|p| {
                self.same_human(&actor.principal, &p.id)
                    && match &grant.subject {
                        Subject::Principal(subject) => subject == &p.id,
                        Subject::Role(role) => self
                            .mission
                            .memberships
                            .get(&p.id)
                            .is_some_and(|m| !m.validity.revoked && m.roles.contains(role)),
                    }
            })
        {
            return Err(Error::Invalid("self escalation"));
        }
        let mut n = self.next(true)?;
        grant.policy_generation = n.policy_generation;
        grant.entity_generation = n.entity_generation;
        n.grants.insert(grant.id.clone(), grant);
        self.transition(actor, n, now)
    }
    pub fn revoke_grant(
        &mut self,
        actor: &AuthenticatedPrincipal,
        grant: &str,
        now: u64,
    ) -> Result<()> {
        let mut n = self.next(true)?;
        n.grants
            .get_mut(grant)
            .ok_or(Error::Invalid("unknown grant"))?
            .validity
            .revoked = true;
        self.transition(actor, n, now)
    }
    fn same_human(&self, left: &str, right: &str) -> bool {
        left == right
            || self
                .mission
                .principals
                .get(left)
                .and_then(|p| p.human.as_ref())
                .is_some_and(|human| {
                    self.mission
                        .principals
                        .get(right)
                        .and_then(|p| p.human.as_ref())
                        == Some(human)
                })
    }
    pub fn authorize(
        &self,
        actor: &AuthenticatedPrincipal,
        scope: &Scope,
        now: u64,
    ) -> Result<Capability> {
        actor.current(&self.trust, &self.mission, now)?;
        scope.validate()?;
        if scope.mission != self.mission.id {
            return Err(Error::Denied);
        }
        self.mission
            .validate_at(now, cfg!(feature = "multi-user"))?;
        let is_owner = self.mission.owners(now).any(|p| p.id == actor.principal);
        let owner_action = matches!(
            scope.action,
            Action::Read
                | Action::ArchiveRead
                | Action::Curate
                | Action::Purge
                | Action::Restore
                | Action::Review
                | Action::Govern
        );
        let mut allow = is_owner && owner_action;
        let mut deny = false;
        for g in self.mission.grants.values() {
            if g.policy_generation != self.mission.policy_generation
                || g.entity_generation != self.mission.entity_generation
                || !g.validity.current(now)
                || g.scope != *scope
                || !self.subject_matches(&g.subject, &actor.principal, now)
            {
                continue;
            }
            let enrollments = self
                .trust
                .entries
                .read()
                .map_err(|_| Error::Indeterminate)?;
            let issuer = enrollments.get(&g.issuer).ok_or(Error::Indeterminate)?;
            if issuer.revoked
                || now >= issuer.expires
                || !self.mission.principals.get(&g.issuer).is_some_and(|p| {
                    p.active && p.kind == PrincipalKind::Human && p.human == issuer.human
                })
            {
                return Err(Error::Indeterminate);
            }
            match g.effect {
                Effect::Allow => allow = true,
                Effect::Deny => deny = true,
            }
        }
        if self.mission.team {
            #[cfg(feature = "multi-user")]
            {
                allow = super::team::enforce(&self.mission, &actor.principal, scope, now, allow)?;
            }
            #[cfg(not(feature = "multi-user"))]
            {
                return Err(state_feature());
            }
        }
        if !allow || deny {
            return Err(Error::Denied);
        }
        let binding = Digest::from_bytes(&canonical_json_bytes(&(
            &actor.principal,
            scope,
            self.mission.revision,
            self.mission.policy_generation,
            self.mission.entity_generation,
            actor.credential_generation,
            actor.expires,
        ))?);
        Ok(Capability {
            actor: actor.clone(),
            scope: scope.clone(),
            binding,
            admitted_at: now,
        })
    }
    /// Authorize a bounded continuous half-open interval, rather than sampling
    /// two endpoints whose matching capability bindings can hide a denied gap.
    /// Conservatively stop at any native policy/enrollment time discontinuity,
    /// including unrelated grants. The host must still recheck revocation and
    /// current policy generations on each protected operation.
    pub fn authorize_until(
        &self,
        actor: &AuthenticatedPrincipal,
        scope: &Scope,
        now: u64,
        not_after: u64,
    ) -> Result<Capability> {
        if not_after <= now {
            return Err(Error::Denied);
        }
        let capability = self.authorize(actor, scope, now)?;
        let mut boundary = actor.expires;
        let enrollments = self
            .trust
            .entries
            .read()
            .map_err(|_| Error::Indeterminate)?;
        for enrollment in enrollments.values() {
            if enrollment.expires > now {
                boundary = boundary.min(enrollment.expires);
            }
        }
        for validity in self
            .mission
            .memberships
            .values()
            .map(|m| &m.validity)
            .chain(self.mission.grants.values().map(|g| &g.validity))
        {
            for time in [validity.not_before, validity.expires] {
                if time > now {
                    boundary = boundary.min(time);
                }
            }
        }
        if not_after > boundary {
            return Err(Error::Denied);
        }
        Ok(capability)
    }
    pub fn recheck(&self, cap: &Capability, scope: &Scope, now: u64) -> Result<()> {
        if &cap.scope != scope {
            return Err(Error::Denied);
        }
        let current = self.authorize(&cap.actor, scope, now)?;
        if current.binding != cap.binding {
            return Err(Error::StaleAuthorization);
        }
        Ok(())
    }
    /// Only for an already-admitted atomic step within its original deadline.
    /// Re-evaluate the original instant against current credential/policy state:
    /// natural expiry alone is not revocation. This never authorizes a new effect.
    pub fn recheck_continuation(&self, cap: &Capability, scope: &Scope) -> Result<()> {
        self.recheck(cap, scope, cap.admitted_at)
    }
    fn subject_matches(&self, subject: &Subject, principal: &str, now: u64) -> bool {
        match subject {
            Subject::Principal(p) => p == principal,
            Subject::Role(r) => self
                .mission
                .memberships
                .get(principal)
                .is_some_and(|m| m.validity.current(now) && m.roles.contains(r)),
        }
    }
    /// Votes must be captured through this authenticated method, not loaded as proof.
    pub fn approve(
        &self,
        actor: &AuthenticatedPrincipal,
        gate: &Gate,
        validity: Validity,
        now: u64,
    ) -> Result<AuthenticatedVote> {
        gate.selector.validate(self.mission.team, 0)?;
        validity.validate()?;
        if self.mission.gates.get(&gate.id) != Some(gate) {
            return Err(Error::Denied);
        }
        if !validity.current(now)
            || gate.binding.policy_generation != self.mission.policy_generation
            || gate.binding.entity_generation != self.mission.entity_generation
            || gate.binding.mission_revision != self.mission.revision
        {
            return Err(Error::StaleAuthorization);
        }
        self.authorize(
            actor,
            &Scope {
                mission: self.mission.id.clone(),
                resource: gate.id.clone(),
                action: Action::Review,
                destination: None,
                artifact: Some(gate.binding.artifact.clone()),
            },
            now,
        )?;
        let p = self
            .mission
            .principals
            .get(&actor.principal)
            .ok_or(Error::Denied)?;
        if p.kind != PrincipalKind::Human {
            return Err(Error::Denied);
        }
        Ok(AuthenticatedVote {
            actor: actor.clone(),
            vote: Vote {
                principal: actor.principal.clone(),
                binding: gate.binding.clone(),
                validity,
            },
        })
    }
    pub fn evaluate_gate(
        &self,
        gate: &Gate,
        votes: &[AuthenticatedVote],
        ai_evidence: Option<&GateEvidence>,
        now: u64,
    ) -> Result<bool> {
        gate.selector.validate(self.mission.team, 0)?;
        if self.mission.gates.get(&gate.id) != Some(gate) {
            return Err(Error::Denied);
        }
        if gate.binding.mission_revision != self.mission.revision
            || gate.binding.policy_generation != self.mission.policy_generation
            || gate.binding.entity_generation != self.mission.entity_generation
        {
            return Err(Error::StaleAuthorization);
        }
        if votes.len() > MAX_ENTITIES {
            return Err(Error::Invalid("vote bound"));
        }
        let author_human = self
            .mission
            .principals
            .get(&gate.author)
            .and_then(|p| p.human.as_ref());
        let mut eligible = BTreeMap::new();
        for v in votes {
            if v.vote.binding != gate.binding || !v.vote.validity.current(now) {
                continue;
            }
            if self
                .approve(&v.actor, gate, v.vote.validity.clone(), now)
                .is_err()
            {
                continue;
            }
            let p = &self.mission.principals[&v.vote.principal];
            if gate.separate_author && (p.id == gate.author || p.human.as_ref() == author_human) {
                continue;
            }
            if let Some(h) = &p.human {
                eligible.insert(p.id.as_str(), h.as_str());
            }
        }
        let ai = match ai_evidence {
            Some(e) if e.binding == gate.binding && now >= e.admitted && now < e.expires => self
                .authorize(
                    &e.actor,
                    &Scope {
                        mission: self.mission.id.clone(),
                        resource: gate.id.clone(),
                        action: Action::Review,
                        destination: None,
                        artifact: Some(gate.binding.artifact.clone()),
                    },
                    now,
                )
                .is_ok(),
            _ => false,
        };
        Ok((!gate.require_ai_evidence || ai) && self.selector(&gate.selector, &eligible, now))
    }
    fn selector(&self, s: &Selector, v: &BTreeMap<&str, &str>, now: u64) -> bool {
        match s {
            Selector::Principal { id } => v.contains_key(id.as_str()),
            Selector::Role {
                id,
                distinct_humans,
            } => {
                v.iter()
                    .filter(|(p, _)| self.subject_matches(&Subject::Role(id.clone()), p, now))
                    .map(|(_, h)| *h)
                    .collect::<BTreeSet<_>>()
                    .len()
                    >= usize::from(*distinct_humans)
            }
            Selector::All { clauses } => clauses.iter().all(|c| self.selector(c, v, now)),
            Selector::Any { clauses } => clauses.iter().any(|c| self.selector(c, v, now)),
        }
    }
}
#[derive(Debug, Clone)]
pub struct AuthenticatedVote {
    actor: AuthenticatedPrincipal,
    vote: Vote,
}
/// Host-issued typed evidence prerequisite, separate from human votes and risk/
/// operation authority. A serialized boolean or digest cannot construct it.
#[derive(Debug)]
pub struct GateEvidence {
    pub(crate) actor: AuthenticatedPrincipal,
    pub(crate) binding: DecisionBinding,
    pub(crate) source: Digest,
    pub(crate) evaluator: Digest,
    pub(crate) configuration: Digest,
    pub(crate) admitted: u64,
    pub(crate) expires: u64,
}
impl GateEvidence {
    pub fn source(&self) -> &Digest {
        &self.source
    }
    pub fn evaluator(&self) -> &Digest {
        &self.evaluator
    }
    pub fn configuration(&self) -> &Digest {
        &self.configuration
    }
}
fn state_feature() -> Error {
    Error::Protocol(StateError::RequiresMultiUser)
}

fn selector_mentions(selector: &Selector, value: &str, role: bool) -> bool {
    match selector {
        Selector::Principal { id } => !role && id == value,
        Selector::Role { id, .. } => role && id == value,
        Selector::All { clauses } | Selector::Any { clauses } => {
            clauses.iter().any(|s| selector_mentions(s, value, role))
        }
    }
}
