//! The coordinator owns these rows. A lost reply is never inferred from a
//! later send or from the worker's account of the conversation.
use super::*;
use crate::trial::harness;
use modernflowbench_core::suite::{
    CallOutcome, End, Locked, Measure, Missing, Namespace, ObservedControls, ProviderCall,
    ProviderLimit, ProviderReport, Report,
};

#[derive(Default)]
pub(in crate::trial) struct Timing {
    pub stopped_ms: Option<i64>,
    pub wait_ms: u64,
    pub limit: Option<ProviderLimit>,
    /// The installed program was still the approved one after the stop.
    pub unchanged: bool,
    /// The attempt ran out of time during a call that is still open.
    pub late: bool,
    /// The worker had answered, but its last call is open, and nobody knows
    /// whether the connection was still there.
    pub lost: bool,
    /// The last request could not leave, because there was no connection.
    pub unconnected: bool,
}

fn ident(s: String) -> Result<Namespace> {
    Ok(s.try_into().map_err(Refusal::from)?)
}

pub(in crate::trial) fn next(db: &Connection) -> Result<(usize, Option<Namespace>)> {
    // The cursor reads the result index. A missing launch there must
    // never make a used place look available again.
    let sql = "SELECT cell,retry_of,
               (SELECT attempt FROM result WHERE started=1 ORDER BY rowid DESC LIMIT 1)
               IS (SELECT attempt FROM launch ORDER BY rowid DESC LIMIT 1)
               FROM next_turn";
    let (cell, previous, current): (usize, Option<String>, bool) =
        db.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    if !current {
        return Err(Refusal::Mismatch.into());
    }
    Ok((cell, previous.map(ident).transpose()?))
}

pub(in crate::trial) fn lease(
    db: &Connection,
    turn: &super::super::Turn,
    boot: &str,
    window: &str,
) -> Result<()> {
    db.execute(
        "INSERT INTO lease VALUES(?,?,?,?,?)",
        params![
            &*turn.attempt,
            turn.cell,
            boot,
            window,
            turn.retry_of.as_deref()
        ],
    )?;
    Ok(())
}

pub(in crate::trial) fn call(db: &Connection, call: &ProviderCall) -> Result<()> {
    let bytes = serde_json::to_vec(&serde_json::json!(call)).map_err(|_| Error::Storage)?;
    db.execute(
        "INSERT INTO provider_call VALUES(?,?)",
        params![&*call.operation, bytes],
    )?;
    Ok(())
}

fn calls(db: &Connection, report: &Report) -> Result<Vec<ProviderCall>> {
    let mut find = db.prepare("SELECT receipt FROM provider_call WHERE id=?")?;
    report
        .operations
        .iter()
        .map(|op| {
            let bytes: Option<Vec<u8>> = find.query_row([&**op], |r| r.get(0)).optional()?;
            let Some(bytes) = bytes else {
                return Ok(ProviderCall::unreported(
                    op.clone(),
                    CallOutcome::Uncertain,
                    Measure::unknown(Missing::Missing),
                ));
            };
            let call: ProviderCall = serde_json::from_slice(&bytes).map_err(|_| Error::Storage)?;
            if call.operation != *op {
                return Err(Refusal::Mismatch.into());
            }
            Ok(call)
        })
        .collect()
}

pub(in crate::trial) fn evidence(
    db: &Connection,
    report: &Report,
    timing: &Timing,
) -> Result<ProviderReport> {
    let sql = "SELECT l.window_digest,l.retry_of,prior.stopped_ms,l.boot=previous.boot
               FROM lease l LEFT JOIN result prior ON prior.attempt=l.retry_of
               LEFT JOIN lease previous ON previous.attempt=l.retry_of WHERE l.attempt=?";
    let (window, retry, previous, same_boot) = db.query_row(sql, [&*report.attempt], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<i64>>(2)?,
            r.get::<_, Option<bool>>(3)?,
        ))
    })?;
    let gap_ms = match (
        retry.as_ref(),
        same_boot,
        previous,
        timing.stopped_ms,
        report.duration_ms,
    ) {
        (None, ..) => Measure::unknown(Missing::NotApplicable),
        (Some(_), Some(true), Some(prior), Some(stop), Some(duration)) => {
            let elapsed = u64::try_from(stop - prior).map_err(|_| Refusal::Mismatch)?;
            Measure::known(elapsed.checked_sub(duration).ok_or(Refusal::Mismatch)?)
        }
        _ => Measure::unknown(Missing::Missing),
    };
    let allowance_wait_ms = match report.duration_ms {
        Some(_) => Measure::known(timing.wait_ms),
        None if report.end == End::NotStarted => Measure::unknown(Missing::NotApplicable),
        None => Measure::unknown(Missing::Missing),
    };
    Ok(ProviderReport {
        window_digest: window.try_into().map_err(Refusal::from)?,
        retry_of: retry.map(ident).transpose()?,
        gap_ms,
        allowance_wait_ms,
        provider_limit: timing.limit,
        calls: calls(db, report)?,
        observed: ObservedControls::default(),
    })
}

pub(super) fn finish(
    tx: &Transaction<'_>,
    trial: &Trial,
    provider: &ProviderReport,
    stopped: Option<i64>,
) -> Result<()> {
    let limit = match provider.provider_limit {
        Some(ProviderLimit::Rate) => Some("rate"),
        Some(ProviderLimit::Allowance) => Some("allowance"),
        None => None,
    };
    tx.execute(
        "INSERT INTO result VALUES(?,?,?,?,?,?)",
        params![
            &*trial.report().attempt,
            trial.attempt(),
            trial.capture(),
            trial.report().end != End::NotStarted,
            stopped,
            limit
        ],
    )?;
    indexed(tx, trial)
}

/// Reading needs no installed program. Its coordinator recorded either nothing
/// about it, or exactly what the plan demands.
pub(in crate::trial) fn verify(db: &Connection, plan: &Locked, trial: &Trial) -> Result<()> {
    if let Some((provider, terms)) = trial.provider().zip(plan.subscription()) {
        let (build, settings) = (&terms.harness_build_digest, &terms.settings_digest);
        let effort = plan.expected().effort.as_ref();
        let known = harness::observed(build, settings, effort, &provider.calls);
        if ![ObservedControls::default(), known].contains(&provider.observed) {
            return Err(Refusal::Mismatch.into());
        }
    }
    indexed(db, trial)
}

/// The frozen evidence, the launch and the indexed repeat decision must agree.
fn indexed(db: &Connection, trial: &Trial) -> Result<()> {
    let Some(provider) = trial.provider() else {
        return Ok(());
    };
    let report = trial.report();
    let sql = "SELECT started,stopped_ms,provider_limit FROM result JOIN lease USING(attempt)
               WHERE attempt=? AND cell=? AND record=? AND capture IS ?
               AND started=EXISTS(SELECT 1 FROM launch WHERE attempt=result.attempt AND cell=lease.cell)";
    let row = db
        .query_row(
            sql,
            params![
                &*report.attempt,
                report.cell,
                trial.attempt(),
                trial.capture()
            ],
            |r| {
                Ok((
                    r.get::<_, bool>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    let (started, stopped_ms, limit) = row.ok_or(Refusal::Mismatch)?;
    let timing = Timing {
        stopped_ms,
        wait_ms: provider
            .allowance_wait_ms
            .value()
            .copied()
            .unwrap_or_default(),
        limit: match limit.as_deref() {
            Some("rate") => Some(ProviderLimit::Rate),
            Some("allowance") => Some(ProviderLimit::Allowance),
            None => None,
            _ => return Err(Refusal::Mismatch.into()),
        },
        unchanged: false,
        late: false,
        lost: false,
        unconnected: false,
    };
    let again = ProviderReport {
        observed: provider.observed.clone(),
        ..evidence(db, report, &timing)?
    };
    if started != (report.end != End::NotStarted)
        || stopped_ms.is_some() != report.duration_ms.is_some()
        || operations(db, &report.attempt)? != report.operations
        || &again != provider
    {
        return Err(Refusal::Mismatch.into());
    }
    Ok(())
}
