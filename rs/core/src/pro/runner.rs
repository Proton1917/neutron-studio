use crate::recovery::{append_text, estimate_tokenx};
use futures_util::{StreamExt, TryFutureExt, stream::FuturesUnordered};
use std::{collections::HashMap, time::Duration};
use tokio::{
    sync::{mpsc, watch},
    time::{self, Instant},
};
use tokio_util::sync::CancellationToken;

use super::{
    TurnStage,
    session::{Job, Session},
};
use crate::{
    engine::timing,
    model::{Completion, Delta, Message, Request, Segment, Status, Usage, UsageModel},
    transport::TransportError,
};

pub type DeltaSink = Box<dyn FnMut(Delta) -> Result<(), String> + Send>;

enum Event {
    Delta(Delta),
    End(Result<Completion, TransportError>),
}

struct Active {
    clock: timing::Invocation,
    cancel: CancellationToken,
    streamed_bytes: usize,
    pending: String,
    saw_reasoning: bool,
    usage: watch::Receiver<Option<Usage>>,
    recorded: Option<(usize, Usage)>,
    summary_model: Option<UsageModel>,
}

impl Active {
    fn observe(&mut self, job: Job, session: &mut Session, delta: &Delta, at: Instant) {
        self.clock.observe(delta, at);
        let text = match (job, delta) {
            (Job::Route(..), Delta::Thinking(text)) => text,
            (Job::Synthesis, Delta::Thinking(text)) if self.streamed_bytes == 0 => text,
            (Job::Route(..), Delta::Text(text)) if session.draft() && !text.trim().is_empty() => {
                session.incomplete_reasoning_usage = true;
                text
            }
            _ => return,
        };
        self.saw_reasoning |= !text.trim().is_empty();
        // Sample short deltas together at each checkpoint without copying large provider frames.
        if text.len() > 4096 {
            self.sample(session);
            session.estimated_tokens += estimate_tokenx(text) as u64;
        } else {
            self.pending.push_str(text);
        }
    }

    fn sample(&mut self, session: &mut Session) {
        session.estimated_tokens += estimate_tokenx(&self.pending) as u64;
        self.pending.clear();
    }

    fn finish(&self, session: &mut Session, answer: &mut Message, end: Instant, reported: bool) {
        if self.saw_reasoning
            && !reported
            && self.usage.borrow().is_none_or(|usage| usage.reasoning == 0)
        {
            session.incomplete_reasoning_usage = true;
        }
        if let Some((index, _)) = self.recorded {
            self.clock.record(answer, index, end);
        }
    }
}

/// Runs each private request through the same streaming protocol adapter as normal chat.
/// The caller owns terminal status and must persist the final message after this returns.
pub async fn run<Fut>(
    request: Request,
    answer: &mut Message,
    cancel: CancellationToken,
    invoke: impl Fn(Request, CancellationToken, DeltaSink) -> Fut + Sync + Send,
    save: impl FnMut(&mut Message) -> Result<(), String> + Send,
) -> Result<(), String>
where
    Fut: Future<Output = Result<Completion, String>> + Send,
{
    run_streamed(
        request,
        answer,
        cancel,
        |req, token, sink| invoke(req, token, sink).map_err(TransportError::Protocol),
        save,
    )
    .await
}

pub(crate) async fn run_streamed<Fut>(
    mut request: Request,
    answer: &mut Message,
    cancel: CancellationToken,
    invoke: impl Fn(Request, CancellationToken, DeltaSink) -> Fut + Sync + Send,
    mut save: impl FnMut(&mut Message) -> Result<(), String> + Send,
) -> Result<(), String>
where
    Fut: Future<Output = Result<Completion, TransportError>> + Send,
{
    if cancel.is_cancelled() {
        return Err("已停止协同推理".into());
    }
    let mut session = Session::load(&request, answer)?;
    session.readback = super::readback::Readback::prepare(&mut request);
    let mut thought = timing::Thought::default();
    let initial_usage = answer.usage;
    let prior_rounds = answer.round_usage.len();
    let initial_ledger = session.coord.ledger.clone();
    let charge = |session: &mut Session, msg: &Message, round: usize| {
        let model = msg
            .summary_models
            .get(&round)
            .map_or(&request.model.model, |m| &m.model);
        session.charge(msg.round_usage[round], model);
    };
    let record = |session: &mut Session, msg: &mut Message, job: Job, child: &mut Active| {
        child.sample(session);
        let Some(usage) = *child.usage.borrow() else {
            return;
        };
        let subtotal = session.usage_mut(job);
        if let Some((round, before)) = child.recorded {
            if msg.round_usage[round] == usage {
                return;
            }
            // A cumulative update may arrive after another route's receipt. Rebuild only
            // this run's totals, without subtracting rounded costs or counting twice.
            *subtotal = before;
            *subtotal += usage;
            msg.round_usage[round] = usage;
            msg.usage = initial_usage;
            session.coord.ledger.restore_usage(&initial_ledger);
            for index in prior_rounds..msg.round_usage.len() {
                msg.usage += msg.round_usage[index];
                charge(session, msg, index);
            }
        } else {
            let index = msg.round_usage.len();
            child.recorded = Some((index, *subtotal));
            if let Some(model) = child.summary_model.take() {
                msg.summary_models.insert(index, model);
            }
            *subtotal += usage;
            msg.round_usage.push(usage);
            msg.usage += usage;
            charge(session, msg, index);
        }
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut active: HashMap<Job, Active> = HashMap::new();
    let mut tasks = FuturesUnordered::new();
    let initial = session.coord.poll_next_actions(session.elapsed);
    session.actions(initial)?;
    let mut tick = time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let start = Instant::now();
    let mut last_save = start;
    let offset = session.elapsed;
    let mut changed = true;
    let mut dirty = false;
    let children = cancel.child_token();
    let _guard = children.clone().drop_guard();

    let result = loop {
        if cancel.is_cancelled() {
            break Err("已停止协同推理".into());
        }
        if session.coord.stage == TurnStage::Finished {
            break Ok(());
        }
        let checkpoint = changed || (dirty && last_save.elapsed() >= Duration::from_millis(120));
        if checkpoint {
            for (&job, child) in &mut active {
                record(&mut session, answer, job, child);
            }
        }
        if changed {
            let jobs = session.jobs();
            active.retain(|job, child| {
                if jobs.contains(job) {
                    return true;
                }
                child.cancel.cancel();
                child.finish(&mut session, answer, Instant::now(), false);
                false
            });
            session.snapshot(answer, false);
            if matches!(answer.segments.last(), Some(Segment::Thinking { text }) if !text.trim().is_empty())
            {
                thought.start(answer);
            }
            if let Err(error) = save(answer) {
                break Err(error);
            }
            changed = false;
            dirty = false;
            last_save = Instant::now();
            for job in jobs {
                if cancel.is_cancelled() {
                    break;
                }
                if active.contains_key(&job) {
                    continue;
                }
                let token = children.child_token();
                // A peer can preempt this job before the coordinator reads the next event.
                // Keep the latest cumulative receipt even when the queued text is discarded.
                let (receipt, usage) = watch::channel(None);
                let next_request = session.request(&request, answer, job);
                active.insert(
                    job,
                    Active {
                        clock: timing::Invocation::default(),
                        cancel: token.clone(),
                        streamed_bytes: 0,
                        pending: String::new(),
                        saw_reasoning: false,
                        usage,
                        recorded: None,
                        summary_model: match (&job, &next_request) {
                            (Job::Summary(_), Ok(req)) => Some(UsageModel {
                                id: req.model.id.clone(),
                                model: req.model.model.clone(),
                                name: req.model.name.clone(),
                                protocol: req.model.protocol,
                                usage_pricing: req
                                    .model
                                    .options
                                    .as_ref()
                                    .and_then(|v| v.get("usagePricing"))
                                    .cloned(),
                            }),
                            _ => None,
                        },
                    },
                );
                let sender = tx.clone();
                let request = match next_request {
                    Ok(req) => req,
                    Err(error) => {
                        let _ = sender.send((
                            job,
                            Instant::now(),
                            Event::End(Err(TransportError::Protocol(error))),
                        ));
                        continue;
                    }
                };
                let feed = sender.clone();
                let latest = receipt.clone();
                let sink: DeltaSink = Box::new(move |delta| {
                    if let Delta::Usage(usage) = delta {
                        latest.send_replace(Some(usage));
                    }
                    feed.send((job, Instant::now(), Event::Delta(delta)))
                        .map_err(|_| "协同推理已结束".to_owned())
                });
                let call = invoke(request, token.clone(), sink);
                tasks.push(async move {
                    let response = tokio::select! {
                        biased;
                        _=token.cancelled()=>return,
                        v=call=>v,
                        _=time::sleep(Duration::from_secs(30)), if matches!(job,Job::Summary(_))=>{
                            token.cancel();
                            Err(TransportError::Protocol("阶段摘要超时".into()))
                        }
                    };
                    if let Ok(result) = &response {
                        receipt.send_replace(Some(result.usage));
                    }
                    let _ = sender.send((job, Instant::now(), Event::End(response)));
                });
            }
        } else if checkpoint {
            session.snapshot(answer, false);
            if let Err(error) = save(answer) {
                break Err(error);
            }
            dirty = false;
            last_save = Instant::now();
        }

        // Deltas and completion use the same queue so the last tag cannot be overtaken.
        let event = tokio::select! {
            _=cancel.cancelled()=>continue,
            _=tick.tick()=>None,
            _=tasks.next(), if !tasks.is_empty()=>continue,
            value=rx.recv()=>value,
        };
        session.elapsed = offset + start.elapsed().as_secs_f64() * 1000.;
        let Some((job, observed_at, event)) = event else {
            let actions = session.coord.poll_next_actions(session.elapsed);
            changed = !actions.is_empty();
            if let Err(e) = session.actions(actions) {
                break Err(e);
            }
            continue;
        };
        let Some(child) = active.get_mut(&job) else {
            continue;
        };
        if let Event::Delta(delta) = &event {
            child.observe(job, &mut session, delta, observed_at);
        }
        match event {
            Event::Delta(Delta::Usage(_)) => dirty = true,
            Event::Delta(Delta::Text(text)) if job == Job::Synthesis => {
                if child.streamed_bytes == 0 && !text.is_empty() {
                    thought.stop(answer);
                    changed = true;
                }
                child.streamed_bytes += text.len();
                append_text(answer, &text);
                dirty = true;
            }
            Event::Delta(Delta::Thinking(_)) if job == Job::Synthesis => dirty = true,
            Event::Delta(delta) => {
                if let Job::Route(id, step, _) = job {
                    let piece = match delta {
                        Delta::Thinking(s) if !session.draft() => s,
                        Delta::Text(s) => {
                            session.coord.ws.routes[id.0].partial.push_str(&s);
                            dirty = true;
                            if !session.draft() {
                                continue;
                            }
                            s
                        }
                        _ => continue,
                    };
                    child.streamed_bytes += piece.len();
                    dirty = true;
                    changed = match session.scan(id, step, piece) {
                        Ok(changed) => changed,
                        Err(e) => break Err(e),
                    };
                }
            }
            Event::End(response) => {
                let mut child = active.remove(&job).unwrap();
                record(&mut session, answer, job, &mut child);
                child.finish(
                    &mut session,
                    answer,
                    observed_at,
                    response.as_ref().is_ok_and(|v| v.reasoning_reported),
                );
                if let Job::Route(id, step, _) = job
                    && let Ok(v) = &response
                {
                    let text = if session.draft() {
                        &v.text
                    } else {
                        &v.thinking
                    };
                    if let Some(tail) = text.get(child.streamed_bytes..).filter(|s| !s.is_empty())
                        && let Err(e) = session.scan(id, step, tail.to_owned())
                    {
                        break Err(e);
                    }
                }
                if let Job::Route(id, step, _) = job
                    && !session.coord.is_active_step(id.as_str().into(), step)
                {
                    changed = true;
                    continue;
                }
                let response = response.map_err(|error| {
                    if job == Job::Synthesis && error.retryable() {
                        answer.status = Status::Interrupted;
                    }
                    error.to_string()
                });
                if let Err(e) = session.finish(job, response, answer, child.streamed_bytes) {
                    break Err(e);
                }
                changed = true;
            }
        }
    };
    children.cancel();
    // Cancellation can race the last batch of already-decoded deltas.
    thought.stop(answer);
    while let Ok((job, observed_at, event)) = rx.try_recv() {
        let Some(child) = active.get_mut(&job) else {
            continue;
        };
        if let Event::Delta(delta) = &event {
            child.observe(job, &mut session, delta, observed_at);
        }
        if let Event::Delta(Delta::Text(text)) = event {
            match job {
                Job::Synthesis => append_text(answer, &text),
                Job::Route(id, step, ..)
                    if session.coord.is_active_step(id.as_str().into(), step) =>
                {
                    let draft = session.draft();
                    let count = session.coord.ws.route_count();
                    let route = &mut session.coord.ws.routes[id.0];
                    route.partial.push_str(&text);
                    if draft {
                        let scanned = route.scanner.push(id, count, &text);
                        route.current_step_reasoning_chars += scanned.prose.chars().count();
                        route.current_step_reasoning.push_str(&scanned.prose);
                    }
                }
                _ => {}
            }
        }
    }
    for (job, mut child) in active {
        record(&mut session, answer, job, &mut child);
        child.finish(&mut session, answer, Instant::now(), false);
    }
    session.snapshot(answer, result.is_err());
    result
}
