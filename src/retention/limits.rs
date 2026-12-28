//! Files settings v1 policy. All consumers, including cleanup, use the same
//! combining rules. A stored choice remains available when a limit is relaxed.
use super::*;
use fuzzypeanut_sdk::settings::{Bounds, Layers, Level, LimitProposal, LimitResult, limit_conflict, resolve_limit};

pub(crate) const DEFAULT_QUOTA: &str = "org.fuzzypeanut.files.default-quota";
pub(super) type Rules = BTreeMap<String, Range>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Range {
    #[serde(default, deserialize_with = "endpoint", skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(default, deserialize_with = "endpoint", skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
}

// Omitted bounds are unbounded. An explicit null clears the whole setting,
// never just one endpoint inside a range.
fn endpoint<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<i64>, D::Error> {
    i64::deserialize(input).map(Some)
}

impl Range {
    pub fn bounds(self) -> Bounds {
        Bounds { min: self.min.map(|n| n as f64), max: self.max.map(|n| n as f64) }
    }

    pub fn validate(self, id: &str, quota: i64) -> Result<(), Fault> {
        let cap = match id {
            TRASH => 365,
            AGE => 3650,
            // Counts are maximum-only at both levels. The dev.10 rollback
            // guard in migration 0010 therefore protects only day-based minima.
            COUNT if self.min.is_none() => 100,
            DEFAULT_QUOTA if self.min.is_none() => quota.min(MAX_REVISION),
            _ => return Err(INVALID),
        };
        if self == Self::default() || [self.min, self.max].into_iter().flatten().any(|n| !(1..=cap).contains(&n)) {
            return Err(INVALID)
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub(crate) struct Policy {
    pub revision: i64,
    pub values: Rules,
}

impl Policy {
    pub fn decode(revision: i64, raw: &str) -> Result<Self, Fault> {
        Ok(Self { revision, values: serde_json::from_str(raw).map_err(|_| UNAVAILABLE)? })
    }

    pub fn snapshot(&self) -> Value { json!({"revision": self.revision, "values": self.values}) }

    pub fn bounds(&self, id: &str) -> Option<Bounds> { self.values.get(id).map(|v| v.bounds()) }
}

#[derive(Clone, Default)]
pub(crate) struct Inherited {
    pub server: Policy,
    pub organization: Policy,
}

pub(crate) async fn load(db: &mut PgConnection, org: &str) -> Result<Inherited, Fault> {
    let (sr, sv, or, ov): (i64, String, i64, String) = sqlx::query_as(
        "SELECT s.revision, s.limits::text, coalesce(o.revision,0), coalesce(o.limits,'{}')::text
         FROM retention_policy s LEFT JOIN retention_policy o ON o.scope=$1 AND o.scope<>'' WHERE s.scope=''")
        .bind(org).fetch_one(db).await?;
    Ok(Inherited { server: Policy::decode(sr, &sv)?, organization: Policy::decode(or, &ov)? })
}

// Shared locks let ordinary saves proceed in parallel. Administration takes
// the exclusive counterpart before reading either policy or any personal row.
pub(crate) async fn share(db: &mut PgConnection) -> Result<(), Fault> {
    sqlx::query("SELECT scope FROM retention_policy WHERE scope='' FOR SHARE").fetch_one(db).await?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Effective {
    pub trash: i32,
    pub count: i32,
    pub age: Option<i32>,
    /// The administrators' minimum age. It also holds back the version count,
    /// so a count never removes a version younger than this (PRD 0068).
    pub floor: Option<i32>,
}

impl Effective {
    pub fn protect(&mut self, prior: Self) {
        self.trash = self.trash.max(prior.trash);
        self.count = self.count.max(prior.count);
        self.age = self.age.zip(prior.age).map(|(now, old)| now.max(old));
        self.floor = self.floor.max(prior.floor);
    }

    pub fn shorter_than(&self, prior: Self) -> bool {
        self.trash < prior.trash || self.versions_shorter_than(prior)
    }

    /// A lower minimum age releases versions to the count, even if the age
    /// choice itself never applied.
    pub fn versions_shorter_than(&self, prior: Self) -> bool {
        self.count < prior.count || self.floor < prior.floor
            || self.age.is_some_and(|age| prior.age.is_none_or(|old| age < old))
    }
}

impl Inherited {
    fn resolve(&self, id: &str, choice: i64) -> Result<LimitResult, Fault> {
        let levels = Layers { server: self.server.bounds(id), organization: self.organization.bounds(id), personal: None };
        resolve_limit(&levels, choice as f64).map_err(|_| UNAVAILABLE)
    }

    pub fn conflict(&self, id: &str, choice: Option<i32>) -> Result<Option<Value>, Fault> {
        let resolved = self.resolve(id, 0)?;
        let inherited = Bounds { min: resolved.min, max: resolved.max };
        let proposal = choice.map(|n| LimitProposal::Choice(n.into()));
        Ok(limit_conflict(&inherited, proposal.as_ref()).map_err(|_| UNAVAILABLE)?.map(|error| json!(error)))
    }

    // The last value is the minimum age, present even when no age applies.
    fn results(&self, own: &Personal) -> Result<(LimitResult, LimitResult, Option<LimitResult>, Option<i32>), Fault> {
        let trash = self.resolve(TRASH, own.trash.unwrap_or(30).into())?;
        let count = self.resolve(COUNT, own.count.unwrap_or(25).into())?;
        // An absent age is unlimited unless an administrator imposed a maximum.
        let age = self.resolve(AGE, own.age.unwrap_or(3650).into())?;
        let finite = own.age.is_some() || age.max.is_some();
        let floor = age.min.map(|days| days as i32);
        Ok((trash, count, finite.then_some(age), floor))
    }

    pub(super) fn effective(&self, own: &Personal) -> Result<Effective, Fault> {
        let (trash, count, age, floor) = self.results(own)?;
        Ok(Effective { trash: trash.value as i32, count: count.value as i32, age: age.map(|v| v.value as i32), floor })
    }

    pub(super) fn response(&self, own: &Personal, default: i64, member: Option<i64>, used: i64) -> Result<Value, Fault> {
        // An explicit choice equal to a bound still comes from the member.
        // A missing age means unlimited, even when the cap is 3650 days.
        fn sourced(result: LimitResult, choice: Option<i32>, fallback: i32) -> Value {
            let requested = f64::from(choice.unwrap_or(fallback));
            let source = if result.value < requested { result.max_source }
                else if result.value > requested { result.min_source }
                else { choice.map(|_| Level::Personal) };
            let mut response = json!(result);
            response["valueSource"] = json!(source);
            response
        }
        let (trash, count, age, _) = self.results(own)?;
        let (quota, source) = self.quota_with_source(default, member)?;
        // A per-member override replaces the organization default. Do not
        // report that default as a bound on this member's actual quota.
        let mut policy = self.clone();
        if member.is_some() { policy.organization.values.remove(DEFAULT_QUOTA); }
        let mut applied = json!(policy.resolve(DEFAULT_QUOTA, quota)?);
        applied["value"] = json!(quota);
        // The operator's own default is a built-in value, not a level's choice.
        applied["valueSource"] = json!((member.is_some() || quota != default).then_some(source));
        Ok(json!({"values": {
            TRASH: sourced(trash, own.trash, 30), COUNT: sourced(count, own.count, 25),
            AGE: age.map(|result| sourced(result, own.age, i32::MAX)), DEFAULT_QUOTA: applied,
            "org.fuzzypeanut.files.storage-used": {"value":used,"source":"personal"}
        }}))
    }

    pub(super) fn quota_with_source(&self, default: i64, member: Option<i64>) -> Result<(i64, Level), Fault> {
        let quota = self.quota(default, member)?;
        let source = match member {
            Some(bytes) if bytes == quota => Level::Organization,
            Some(_) => Level::Server,
            None if self.organization.values.contains_key(DEFAULT_QUOTA)
                && self.server_quota_limit().is_none_or(|cap| quota < cap)
                && quota < default => Level::Organization,
            None => Level::Server,
        };
        Ok((quota, source))
    }

    pub fn server_quota_limit(&self) -> Option<i64> {
        self.server.values.get(DEFAULT_QUOTA).and_then(|v| v.max)
    }

    pub fn quota(&self, default: i64, member: Option<i64>) -> Result<i64, Fault> {
        // A member override replaces the organization default, never a server cap.
        // Keep preexisting overrides until a limit is actually configured.
        if let Some(member) = member {
            let cap = self.server_quota_limit();
            return Ok(cap.map_or(member, |cap| member.min(cap).min(default)))
        }
        if self.server.values.get(DEFAULT_QUOTA).is_none() && self.organization.values.get(DEFAULT_QUOTA).is_none() {
            return Ok(default)
        }
        Ok((self.resolve(DEFAULT_QUOTA, default)?.value as i64).min(default))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(min: Option<i64>, max: Option<i64>) -> Policy {
        Policy { revision: 1, values: BTreeMap::from([(AGE.into(), Range { min, max })]) }
    }

    #[test]
    fn a_minimum_age_is_a_floor_only_when_an_administrator_sets_one() {
        let own = Personal { count: Some(1), ..Personal::default() };
        let open = Inherited::default().effective(&own).unwrap();
        assert_eq!((open.age, open.floor), (None, None));
        let capped = Inherited { server: policy(None, Some(90)), ..Inherited::default() }.effective(&own).unwrap();
        assert_eq!((capped.age, capped.floor), (Some(90), None));
        let held = Inherited { organization: policy(Some(60), None), ..Inherited::default() }.effective(&own).unwrap();
        assert_eq!((held.count, held.age, held.floor), (1, None, Some(60)));
        // The server's maximum masks a larger organization minimum.
        let masked = Inherited { server: policy(None, Some(7)), organization: policy(Some(60), None) }.effective(&own).unwrap();
        assert_eq!((masked.age, masked.floor), (Some(7), Some(7)));
    }

    #[test]
    fn dropping_the_floor_shortens_retention_and_stays_protected() {
        let own = Personal { count: Some(1), ..Personal::default() };
        let held = Inherited { server: policy(Some(60), None), ..Inherited::default() }.effective(&own).unwrap();
        let mut open = Inherited::default().effective(&own).unwrap();
        assert!(open.shorter_than(held) && !held.shorter_than(open));
        open.protect(held);
        assert_eq!(open.floor, Some(60));
        assert!(!open.shorter_than(held));
    }
}
