use super::*;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior::Immediate, params};

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Uncertain,
    Quarantined,
    Settled(Charge),
    /// A confirmed refusal, with no model work or charge.
    Refused,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub operation: Id,
    pub status: Status,
    pub reserved_units: i64,
    pub billing: Billing,
}
impl Entry {
    /// Included subscription use has no attributable USD price.
    pub fn cost_usd_micros(&self) -> Option<i64> {
        match self.status {
            Status::Settled(Charge::Billed(n)) => Some(n),
            Status::Settled(Charge::ProvenUnsent) if self.billing == Billing::Api => Some(0),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum DisputeReason {
    OverCap,
    ConflictingReceipts,
    ReusedReceipt,
    WrongBasisOrUnits,
}

/// At most 128 observed amounts. These are competing claims, never a total.
#[derive(Debug, PartialEq, Eq)]
pub struct Dispute {
    pub reasons: Vec<DisputeReason>,
    pub observations: Vec<Charge>,
}

impl Terms {
    fn pools(&self) -> [(String, i64); 2] {
        let route = self.scope.route;
        [
            (
                subscription::account(route, self.window),
                self.account_limit,
            ),
            (Id::bind(("plan", self.scope.plan)).hex(), self.plan_limit),
        ]
    }
}

impl Lease {
    fn unit(&self) -> &'static str {
        if self.subscription.is_some() {
            "calls"
        } else {
            self.terms.scope.route.billing.unit()
        }
    }

    fn check_window(&self, db: &Connection, subscriptions: bool, boot: &str) -> Result<()> {
        if subscriptions {
            let pool = subscription::account(self.scope().route, self.window());
            if let Some(error) = subscription::stopped(db, &pool, self.scope().plan, boot)? {
                return Err(error);
            }
        }
        Ok(())
    }
}

pub(super) fn check_pool(
    db: &Connection,
    id: &str,
    unit: &str,
    limit: i64,
    now: i64,
    boot: &str,
) -> Result<()> {
    let valid: bool = db.query_row(
        "SELECT unit=? AND ceiling=? AND reserve=0 FROM pool WHERE id=?",
        (unit, limit, id),
        |r| r.get(0),
    )?;
    if !valid {
        return Err(Error::Denied);
    }
    if db
        .prepare("SELECT 1 FROM frozen_pool WHERE pool_id=?")?
        .exists([id])?
    {
        return Err(Error::Quarantined);
    }
    if let Some((until, prior)) = db
        .query_row(
            "SELECT until_boot_ms,boot_id FROM pause WHERE account_pool=?",
            [id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    {
        if prior != boot {
            return Err(Error::NewWindowRequired);
        }
        if now < until {
            return Err(Error::Throttled(until));
        }
    }
    Ok(())
}

fn check_active(db: &Connection, lease: &Lease, now: i64, boot: &str, epoch: i64) -> Result<()> {
    if let Some(grant) = lease.subscription {
        subscription::granted(db, lease.scope().plan, grant.binding)?;
    }
    let active = db
        .prepare(
            "SELECT 1 FROM lease JOIN coordinator USING(epoch)
            WHERE id=? AND revoked=0 AND boot_id=? AND deadline_boot_ms>?
            AND grant_digest=? AND epoch=?",
        )?
        .exists(params![
            lease.id.hex(),
            boot,
            now,
            Id::bind(lease.terms).hex(),
            epoch
        ])?;
    if !active {
        return Err(Error::Revoked);
    }
    Ok(())
}

impl Store {
    pub(super) fn validate_active(&self, lease: &Lease, now: i64) -> Result<()> {
        check_active(&self.db, lease, now, &self.boot, self.epoch)
    }

    pub(super) fn validate_lease(
        &self,
        lease: &Lease,
        now: i64,
        allow_throttle: bool,
    ) -> Result<()> {
        self.validate_active(lease, now)?;
        lease.check_window(&self.db, self.subscriptions, &self.boot)?;
        for (pool, limit) in lease.terms.pools() {
            match check_pool(&self.db, &pool, lease.unit(), limit, now, &self.boot) {
                // Still check the plan pool if the account is paused.
                Err(Error::Throttled(_)) if allow_throttle => continue,
                result => result?,
            }
        }
        Ok(())
    }

    /// Fails if a request was sent with this lease, or could have been.
    pub(super) fn unused(&self, lease: &Lease) -> Result<()> {
        let mut request = self.db.prepare("SELECT 1 FROM dispatch WHERE lease_id=?")?;
        if request.exists([lease.id.hex()])? {
            return Err(Error::Duplicate);
        }
        Ok(())
    }

    pub(super) fn reserve(
        &mut self,
        t: Terms,
        now: i64,
        login: Id,
        subscription: Option<subscription::Grant>,
    ) -> Result<Lease> {
        if t.allowance <= 0 || t.max_calls <= 0 || t.plan_limit <= 0 || t.account_limit <= 0 {
            return Err(Error::Unenforceable);
        }
        let id = Id::bind(("lease", login, self.epoch, &self.boot, t));
        let key = id.hex();
        let tx = self.db.transaction_with_behavior(Immediate)?;
        // Expiry fences future use, but never settles an unacknowledged call.
        if tx.execute(
            "UPDATE lease SET revoked=1 WHERE revoked=0 AND deadline_boot_ms<=?",
            [now],
        )? > 0
        {
            release(&tx)?;
        }
        if tx
            .prepare("SELECT 1 FROM lease WHERE attempt=?")?
            .exists([t.scope.attempt.hex()])?
        {
            return Err(Error::Duplicate);
        }
        let scope = t.scope;
        let lease = Lease {
            id,
            terms: t,
            login,
            subscription,
        };
        if let Some(grant) = subscription {
            subscription::granted(&tx, scope.plan, grant.binding)?;
        } else {
            let binding = Id::bind((
                scope.principal,
                scope.route,
                scope.data,
                scope.purpose,
                t.window,
            ))
            .hex();
            tx.execute(
                "INSERT INTO plan_binding VALUES (?,?) ON CONFLICT(plan_digest) DO NOTHING",
                (scope.plan.hex(), &binding),
            )?;
            if !tx
                .prepare("SELECT 1 FROM plan_binding WHERE plan_digest=? AND binding=?")?
                .exists((scope.plan.hex(), binding))?
            {
                return Err(Error::Denied);
            }
        }
        tx.execute(
            "INSERT INTO lease(id,attempt,plan_digest,grant_digest,epoch,boot_id,deadline_boot_ms,max_calls)
            VALUES (?,?,?,?,?,?,?,?)",
            params![
                key,
                t.scope.attempt.hex(),
                t.scope.plan.hex(),
                Id::bind(t).hex(),
                self.epoch,
                self.boot,
                t.deadline_boot_ms,
                t.max_calls
            ],
        )?;
        lease.check_window(&tx, self.subscriptions, &self.boot)?;
        let unit = lease.unit();
        for (pool, limit) in t.pools() {
            tx.execute(
                "INSERT INTO pool VALUES (?,?,?,0) ON CONFLICT(id) DO NOTHING",
                params![pool, unit, limit],
            )?;
            check_pool(&tx, &pool, unit, limit, now, &self.boot)?;
            let used: i64 = tx.query_row(
                "SELECT coalesce(sum(units),0) FROM pool_usage WHERE pool_id=?",
                [&pool],
                |r| r.get(0),
            )?;
            if used > limit || t.allowance > limit - used {
                return Err(Error::Exhausted);
            }
            tx.execute(
                "INSERT INTO claim VALUES (?,?,?,NULL)",
                params![key, pool, t.allowance],
            )?;
        }
        tx.commit()?;
        Ok(lease)
    }

    pub(super) fn revoke(&mut self, id: Option<Id>) -> Result<()> {
        let id = id.map(Id::hex);
        let tx = self.db.transaction_with_behavior(Immediate)?;
        if id.is_some()
            && !tx
                .prepare("SELECT 1 FROM lease WHERE id=?")?
                .exists([&id])?
        {
            return Err(Error::Denied);
        }
        tx.execute(
            "UPDATE lease SET revoked=1 WHERE revoked=0 AND (?1 IS NULL OR id=?1)",
            [id],
        )?;
        release(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// `broken` says how many open calls of this lease get no reply any more.
    pub(super) fn dispatch(
        &mut self,
        lease: &Lease,
        request: Request,
        now: i64,
        broken: i64,
    ) -> Result<()> {
        let status = self.try_dispatch(lease, request, now, broken);
        self.dispatch_status(lease, now, status)
    }

    pub(super) fn dispatch_status(
        &self,
        lease: &Lease,
        now: i64,
        status: Result<()>,
    ) -> Result<()> {
        // A peer's pause can outlast this attempt even when it leaves
        // time for the peer. The unsent operation has been rolled back.
        match (status, lease.subscription) {
            (Err(Error::Throttled(until)), Some(grant)) => Err(match grant.pause(now, until) {
                subscription::Pause::Fits => Error::Throttled(until),
                subscription::Pause::TooLate => Error::RetryTooLate(until),
                subscription::Pause::Never => subscription::stop_plan(&self.db, lease)?,
            }),
            (result, _) => result,
        }
    }

    fn try_dispatch(
        &mut self,
        lease: &Lease,
        request: Request,
        now: i64,
        broken: i64,
    ) -> Result<()> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let t = lease.terms;
        let key = lease.id.hex();
        let op = request.operation().hex();
        let billing = t.scope.route.billing;
        check_active(&tx, lease, now, &self.boot, self.epoch)?;
        if tx
            .prepare("SELECT 1 FROM dispatch WHERE operation=?")?
            .exists([&op])?
        {
            return Err(Error::Duplicate);
        }
        let (calls, used): (i64, i64) = if lease.subscription.is_some() {
            // One request at a time per declared attempt. A co-tenant's
            // attempts remain independent while this one awaits a receipt.
            // Only calls that can get no reply any more leave room for
            // another one, and the approval limits their number.
            let count = |view: &str| -> Result<i64> {
                let sql = format!("SELECT count(*) FROM {view} WHERE lease_id=?");
                Ok(tx.query_row(&sql, [&key], |r| r.get(0))?)
            };
            let open = count("unresolved")?;
            if open > broken || (open > 0 && broken >= t.allowance - t.max_calls) {
                return Err(Error::Uncertain);
            }
            let used = count("counted_call")?;
            (used - broken, used)
        } else {
            tx.query_row(
                "SELECT count(*),coalesce(sum(coalesce(s.units,d.max_units)),0)
            FROM dispatch d LEFT JOIN settlement s USING(operation) WHERE lease_id=?",
                [&key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
        };
        if calls >= t.max_calls || used > t.allowance || request.request_cap > t.allowance - used {
            return Err(Error::Exhausted);
        }
        lease.check_window(&tx, self.subscriptions, &self.boot)?;
        let pools = t.pools();
        let cap = if billing == Billing::Api {
            request.request_cap
        } else {
            0
        };
        tx.execute(
            "INSERT INTO dispatch VALUES(?,?,?,?,?,?,?,?)",
            params![
                op,
                key,
                Id::bind(t.scope.route).hex(),
                request.request.hex(),
                cap,
                pools[0].0,
                billing.mode(),
                if lease.subscription.is_some() {
                    i64::MAX
                } else {
                    request.request_cap
                }
            ],
        )?;
        if lease.subscription.is_some() {
            // Only a committed dispatch proves the prior wait elapsed on
            // this boot. Never compare a pending wait across boots.
            tx.execute(
                "DELETE FROM pause WHERE account_pool=? AND boot_id=? AND until_boot_ms<=?",
                params![pools[0].0, self.boot, now],
            )?;
        }
        for (pool, limit) in pools {
            check_pool(&tx, &pool, lease.unit(), limit, now, &self.boot)?;
            if tx.execute(
                "INSERT INTO dispatch_claim SELECT ?,lease_id,pool_id FROM claim
                WHERE lease_id=? AND pool_id=? AND amount=? AND release_proof IS NULL",
                params![op, key, pool, t.allowance],
            )? != 1
            {
                return Err(Error::Denied);
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(super) fn pause(&mut self, t: Terms, until: i64) -> Result<i64> {
        pause(&self.db, &t.pools()[0].0, until, &self.boot)
    }

    pub(super) fn refuse(
        &mut self,
        r: Receipt,
        limit: Refusal,
        lease: &Lease,
        now: i64,
        active: bool,
    ) -> Result<Error> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let blocked = Self::record_receipt(&tx, r)?;
        let decision =
            subscription::refused(&tx, r.operation, limit, lease, now, &self.boot, active)?;
        tx.commit()?;
        if blocked {
            return Err(Error::Quarantined);
        }
        Ok(decision)
    }

    pub(super) fn record(&mut self, r: Receipt) -> Result<()> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let blocked = Self::record_receipt(&tx, r)?;
        tx.commit()?;
        if blocked {
            Err(Error::Quarantined)
        } else {
            Ok(())
        }
    }

    fn record_receipt(tx: &Connection, r: Receipt) -> Result<bool> {
        let op = r.operation.hex();
        if !tx
            .prepare("SELECT 1 FROM dispatch WHERE operation=? AND route_digest=?")?
            .exists(params![op, Id::bind(r.route).hex()])?
        {
            return Err(Error::Denied);
        }
        let (basis, usd, units) = match r.charge {
            Charge::Included(n) => ("subscription", None, n),
            Charge::Billed(n) => ("billed", Some(n), n),
            Charge::ProvenUnsent => ("unsent", Some(0), 0),
        };
        if units < 0 {
            return Err(Error::Denied);
        }
        // Never accept an evidence digest from a peer. One provider receipt
        // cannot be attributed to two operations, even across model changes.
        let key = Id::bind(("receipt", r.route.provider, r.route.account, r.provider_key)).hex();
        let evidence = Id::bind((&op, &key, r.route, r.charge)).hex();
        let existing = tx
            .query_row(
                "SELECT basis,usd_micros,units FROM receipt
            WHERE operation=? AND receipt_key=? AND evidence_digest=?",
                params![op, key, evidence],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()?;
        if let Some((old, amount, n)) = existing {
            if (old.as_str(), amount, n) != (basis, usd, units) {
                return Err(Error::Storage);
            }
        } else {
            tx.execute(
                "INSERT INTO receipt VALUES(?,?,?,?,?,?)",
                params![op, key, evidence, basis, usd, units],
            )?;
        }
        let blocked = tx
            .prepare("SELECT 1 FROM blocked WHERE operation=?")?
            .exists([&op])?;
        release(tx)?;
        Ok(blocked)
    }

    pub(super) fn dispute(&self, operation: Id, offset: u32) -> Result<Option<Dispute>> {
        let op = operation.hex();
        let mut q = self
            .db
            .prepare("SELECT DISTINCT reason FROM blocked WHERE operation=? ORDER BY reason")?;
        let mut rows = q.query([&op])?;
        let mut reasons = Vec::new();
        while let Some(row) = rows.next()? {
            reasons.push(match row.get::<_, String>(0)?.as_str() {
                "over_cap" => DisputeReason::OverCap,
                "conflict" => DisputeReason::ConflictingReceipts,
                "reused_receipt" => DisputeReason::ReusedReceipt,
                "wrong_basis_or_units" => DisputeReason::WrongBasisOrUnits,
                _ => return Err(Error::Storage),
            });
        }
        if reasons.is_empty() {
            return Ok(None);
        }
        let mut q = self.db.prepare(
            "SELECT basis,usd_micros,units FROM receipt
            WHERE operation=? ORDER BY rowid LIMIT 128 OFFSET ?",
        )?;
        let mut rows = q.query((&op, offset))?;
        let mut observations = Vec::new();
        while let Some(row) = rows.next()? {
            observations.push(match row.get::<_, String>(0)?.as_str() {
                "subscription" => Charge::Included(row.get(2)?),
                "billed" => Charge::Billed(row.get(1)?),
                "unsent" => Charge::ProvenUnsent,
                _ => return Err(Error::Storage),
            });
        }
        Ok(Some(Dispute {
            reasons,
            observations,
        }))
    }

    pub(super) fn attempts(&self, plan: Id) -> Result<BTreeMap<String, bool>> {
        let mut rows = self.db.prepare(
            "SELECT attempt,id IN (SELECT lease_id FROM dispatch) FROM lease WHERE plan_digest=?",
        )?;
        let rows = rows.query_map([plan.hex()], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn journal(&self, after: Option<Id>) -> Result<Vec<Entry>> {
        let mut q = self.db.prepare(
            "SELECT operation FROM dispatch WHERE operation>? ORDER BY operation LIMIT 128",
        )?;
        let mut rows = q.query([after.map(Id::hex).unwrap_or_default()])?;
        let mut page = Vec::new();
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            if key.len() != 64 || !key.is_ascii() {
                return Err(Error::Storage);
            }
            let mut bytes = [0; 32];
            for (i, byte) in bytes.iter_mut().enumerate() {
                *byte =
                    u8::from_str_radix(&key[i * 2..i * 2 + 2], 16).map_err(|_| Error::Storage)?;
            }
            page.push(self.entry(Id(bytes))?);
        }
        Ok(page)
    }

    pub(super) fn entry(&self, operation: Id) -> Result<Entry> {
        let op = operation.hex();
        let (mode, reserved_units): (String, i64) = self
            .db
            .query_row(
                "SELECT mode,CASE WHEN unit='calls' THEN 1 ELSE max_units END
                FROM dispatch JOIN pool ON pool.id=account_pool WHERE operation=?",
                [&op],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(Error::Denied)?;
        let billing = if mode == "api" {
            Billing::Api
        } else {
            Billing::Subscription
        };
        let result = self
            .db
            .query_row(
                "SELECT basis,units FROM settlement WHERE operation=?",
                [&op],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?;
        let status = match result {
            Some(_)
                if self.subscriptions
                    && self
                        .db
                        .prepare("SELECT 1 FROM refusal WHERE operation=?")?
                        .exists([&op])? =>
            {
                Status::Refused
            }
            Some((basis, n)) => Status::Settled(match basis.as_str() {
                "subscription" => Charge::Included(n),
                "billed" => Charge::Billed(n),
                "unsent" => Charge::ProvenUnsent,
                _ => return Err(Error::Storage),
            }),
            None if self
                .db
                .prepare("SELECT 1 FROM blocked WHERE operation=?")?
                .exists([&op])? =>
            {
                Status::Quarantined
            }
            None => Status::Uncertain,
        };
        Ok(Entry {
            operation,
            status,
            reserved_units,
            billing,
        })
    }
}

pub(super) fn pause(db: &Connection, pool: &str, until: i64, boot: &str) -> Result<i64> {
    // Replies can arrive out of order. A shorter pause never lifts a longer one.
    Ok(db.query_row(
        "INSERT INTO pause VALUES(?,?,?) ON CONFLICT(account_pool)
            DO UPDATE SET until_boot_ms=max(until_boot_ms,excluded.until_boot_ms)
            RETURNING until_boot_ms",
        params![pool, until, boot],
        |row| row.get(0),
    )?)
}

pub(super) fn release(db: &Connection) -> Result<()> {
    db.execute(
        "UPDATE claim SET release_proof='reconciled' WHERE release_proof IS NULL
        AND lease_id IN (SELECT id FROM lease WHERE revoked=1)
        AND NOT EXISTS(SELECT 1 FROM unresolved WHERE lease_id=claim.lease_id)",
        [],
    )?;
    Ok(())
}
