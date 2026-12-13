use super::JobOutput;
use crate::flow::Cancelled;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    LoadWt,
    LoadKo,
    Align,
    Compare,
    Nested,
    Strands,
    SmoothObjects,
    SmoothNested,
    Crosses,
}

impl JobKind {
    pub(crate) const ALL: [JobKind; 9] = [
        JobKind::LoadWt,
        JobKind::LoadKo,
        JobKind::Align,
        JobKind::Compare,
        JobKind::Nested,
        JobKind::Strands,
        JobKind::SmoothObjects,
        JobKind::SmoothNested,
        JobKind::Crosses,
    ];

    fn index(self) -> usize {
        self as usize
    }

    fn coalesces_while_running(self) -> bool {
        !matches!(self, JobKind::LoadWt | JobKind::LoadKo)
    }

    pub fn affects_numbers(self) -> bool {
        matches!(
            self,
            JobKind::LoadWt | JobKind::LoadKo | JobKind::Align | JobKind::Compare
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            JobKind::LoadWt => "Loading surface 1",
            JobKind::LoadKo => "Loading surface 2",
            JobKind::Align => "Aligning",
            JobKind::Compare => "Comparing",
            JobKind::Nested => "Building nested surfaces",
            JobKind::Strands => "Selecting strands",
            JobKind::SmoothObjects | JobKind::SmoothNested => "Smoothing surfaces",
            JobKind::Crosses => "Placing crosses",
        }
    }
}

pub struct Cancel {
    generation: u64,
    latest: Arc<AtomicU64>,
}

impl Cancel {
    pub fn cancelled(&self) -> bool {
        self.latest.load(Ordering::SeqCst) != self.generation
    }

    pub fn check(&self) -> Result<(), Cancelled> {
        if self.cancelled() {
            Err(Cancelled)
        } else {
            Ok(())
        }
    }
}

type Waker = Arc<dyn Fn() + Send + Sync>;
type JobResult = Result<JobOutput, Cancelled>;
type Work = Box<dyn FnOnce(&Cancel) -> JobResult + Send>;
type Task = Box<dyn FnOnce() + Send>;

enum Runner {
    Threads,
    #[cfg(test)]
    Stepped {
        queue: VecDeque<(JobKind, Task)>,
        held: Vec<JobKind>,
    },
}

impl Runner {
    fn start(&mut self, kind: JobKind, task: Task) {
        match self {
            Runner::Threads => {
                let _ = kind;
                std::thread::spawn(task);
            }
            #[cfg(test)]
            Runner::Stepped { queue, .. } => queue.push_back((kind, task)),
        }
    }
}

struct QueuedRequest {
    generation: u64,
    work: Work,
}

#[derive(Default)]
struct KindState {
    latest: Arc<AtomicU64>,
    started: usize,
    queued: Option<QueuedRequest>,
    result_pending: bool,
    #[cfg(test)]
    panic_next: bool,
}

type Finished = (JobKind, u64, JobResult);

pub struct Jobs {
    kinds: [KindState; JobKind::ALL.len()],
    tx: Sender<Finished>,
    rx: Receiver<Finished>,
    finished: VecDeque<Finished>,
    waker: Option<Waker>,
    runner: Runner,
}

impl Default for Jobs {
    fn default() -> Self {
        Jobs::with_runner(Runner::Threads)
    }
}

impl Jobs {
    fn with_runner(runner: Runner) -> Self {
        let (tx, rx) = channel();
        Jobs {
            kinds: Default::default(),
            tx,
            rx,
            finished: VecDeque::new(),
            waker: None,
            runner,
        }
    }

    #[cfg(test)]
    pub fn stepped() -> Self {
        Jobs::with_runner(Runner::Stepped {
            queue: VecDeque::new(),
            held: Vec::new(),
        })
    }

    #[cfg(test)]
    pub fn run_started(&mut self) -> bool {
        let Runner::Stepped { queue, held } = &mut self.runner else {
            return false;
        };
        let (waiting, ready): (VecDeque<_>, VecDeque<_>) = std::mem::take(queue)
            .into_iter()
            .partition(|(kind, _)| held.contains(kind));
        *queue = waiting;
        let ran = !ready.is_empty();
        for (_, task) in ready {
            task();
        }
        ran
    }

    #[cfg(test)]
    pub fn hold(&mut self, kind: JobKind, hold: bool) {
        let Runner::Stepped { held, .. } = &mut self.runner else {
            panic!("only a stepped runner holds jobs");
        };
        held.retain(|k| *k != kind);
        if hold {
            held.push(kind);
        }
    }

    #[cfg(test)]
    pub fn panic_next(&mut self, kind: JobKind) {
        self.state_mut(kind).panic_next = true;
    }

    fn state(&self, kind: JobKind) -> &KindState {
        &self.kinds[kind.index()]
    }

    fn state_mut(&mut self, kind: JobKind) -> &mut KindState {
        &mut self.kinds[kind.index()]
    }

    pub fn set_waker(&mut self, waker: impl Fn() + Send + Sync + 'static) {
        self.waker = Some(Arc::new(waker));
    }

    pub fn fresh(&self) -> Jobs {
        let runner = match self.runner {
            Runner::Threads => Runner::Threads,
            #[cfg(test)]
            Runner::Stepped { .. } => Runner::Stepped {
                queue: VecDeque::new(),
                held: Vec::new(),
            },
        };
        Jobs {
            waker: self.waker.clone(),
            ..Jobs::with_runner(runner)
        }
    }

    pub fn submit(
        &mut self,
        kind: JobKind,
        work: impl FnOnce(&Cancel) -> JobResult + Send + 'static,
    ) {
        let state = self.state_mut(kind);
        let generation = state.latest.fetch_add(1, Ordering::SeqCst) + 1;
        state.result_pending = true;
        if kind.coalesces_while_running() && state.started > 0 {
            state.queued = Some(QueuedRequest {
                generation,
                work: Box::new(work),
            });
        } else {
            self.start(kind, generation, Box::new(work));
        }
    }

    fn start(&mut self, kind: JobKind, generation: u64, work: Work) {
        let state = self.state_mut(kind);
        #[cfg(test)]
        let work: Work = if std::mem::take(&mut state.panic_next) {
            Box::new(|_| panic!("injected failure"))
        } else {
            work
        };
        let latest = Arc::clone(&state.latest);
        state.started += 1;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runner.start(
            kind,
            Box::new(move || {
                let cancel = Cancel { generation, latest };
                let output =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&cancel)))
                        .unwrap_or_else(|payload| {
                            Ok(JobOutput::Panicked(panic_message(&*payload)))
                        });
                let _ = tx.send((kind, generation, output));
                if let Some(w) = waker {
                    w();
                }
            }),
        );
    }

    pub fn supersede(&mut self, kind: JobKind) {
        let state = self.state_mut(kind);
        state.latest.fetch_add(1, Ordering::SeqCst);
        state.queued = None;
        state.result_pending = false;
    }

    pub fn result_pending(&self, kind: JobKind) -> bool {
        self.state(kind).result_pending
    }

    pub fn apply_outputs<T>(
        owner: &mut T,
        jobs: fn(&mut T) -> &mut Jobs,
        mut apply: impl FnMut(&mut T, JobKind, JobOutput),
    ) {
        while let Some((kind, output)) = jobs(owner).next_output() {
            apply(owner, kind, output);
        }
    }

    fn next_output(&mut self) -> Option<(JobKind, JobOutput)> {
        self.receive();
        while let Some((kind, generation, output)) = self.finished.pop_front() {
            let state = self.state_mut(kind);
            if generation != state.latest.load(Ordering::SeqCst) {
                continue;
            }
            state.result_pending = false;
            if let Ok(output) = output {
                return Some((kind, output));
            }
        }
        None
    }

    fn receive(&mut self) {
        while let Ok(finished) = self.rx.try_recv() {
            let state = self.state_mut(finished.0);
            state.started = state.started.saturating_sub(1);
            self.finished.push_back(finished);
        }
        for kind in JobKind::ALL {
            if self.state(kind).started > 0 {
                continue;
            }
            if let Some(QueuedRequest { generation, work }) = self.state_mut(kind).queued.take() {
                self.start(kind, generation, work);
            }
        }
    }

    #[cfg(test)]
    pub fn running(&self, kind: JobKind) -> usize {
        self.state(kind).started
    }

    pub fn running_or_queued(&self) -> Vec<JobKind> {
        JobKind::ALL
            .into_iter()
            .filter(|&k| self.state(k).started > 0 || self.state(k).queued.is_some())
            .collect()
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "job panicked".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn outputs(j: &mut Jobs) -> Vec<(JobKind, JobOutput)> {
        let mut got = Vec::new();
        Jobs::apply_outputs(j, |j| j, |_, kind, output| got.push((kind, output)));
        got
    }

    fn run_all(j: &mut Jobs) -> Vec<(JobKind, JobOutput)> {
        let mut got = Vec::new();
        loop {
            j.run_started();
            got.extend(outputs(j));
            if j.running_or_queued().is_empty() {
                return got;
            }
        }
    }

    fn wait_for_outputs(j: &mut Jobs, timeout: Duration) -> Vec<(JobKind, JobOutput)> {
        let start = Instant::now();
        let mut got = Vec::new();
        loop {
            got.extend(outputs(j));
            if j.running_or_queued().is_empty() {
                return got;
            }
            assert!(start.elapsed() < timeout, "jobs did not finish in time");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn older_results_are_dropped() {
        let mut j = Jobs::stepped();
        j.submit(JobKind::Compare, |_| Ok(JobOutput::Test(1)));
        j.submit(JobKind::Compare, |_| Ok(JobOutput::Test(2)));
        assert_eq!(
            run_all(&mut j),
            vec![(JobKind::Compare, JobOutput::Test(2))]
        );
    }

    #[test]
    fn an_output_superseded_after_it_finished_is_not_handed_out() {
        let mut j = Jobs::stepped();
        j.submit(JobKind::LoadWt, |_| Ok(JobOutput::Test(1)));
        j.submit(JobKind::Align, |_| Ok(JobOutput::Test(2)));
        j.run_started();
        let mut got = Vec::new();
        Jobs::apply_outputs(
            &mut j,
            |j| j,
            |j, kind, output| {
                got.push((kind, output));
                j.supersede(JobKind::Align);
            },
        );
        assert_eq!(
            got,
            [(JobKind::LoadWt, JobOutput::Test(1))],
            "Align finished, but was superseded before it was taken"
        );
        assert!(j.running_or_queued().is_empty());
    }

    #[test]
    fn newer_result_arriving_first_still_wins() {
        let mut j = Jobs::default();
        let (tx, rx) = mpsc::channel::<()>();
        j.submit(JobKind::LoadWt, move |_| {
            rx.recv().unwrap();
            Ok(JobOutput::Test(1))
        });
        j.submit(JobKind::LoadWt, |_| Ok(JobOutput::Test(2)));
        let start = Instant::now();
        let mut got = Vec::new();
        while got.is_empty() {
            got.extend(outputs(&mut j));
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(2));
        }
        tx.send(()).unwrap();
        got.extend(wait_for_outputs(&mut j, Duration::from_secs(5)));
        assert_eq!(got, vec![(JobKind::LoadWt, JobOutput::Test(2))]);
    }

    #[test]
    fn cancel_flag_trips_for_the_superseded_kind_only() {
        let mut j = Jobs::stepped();
        let (seen_tx, seen_rx) = mpsc::channel::<(&'static str, bool)>();
        let tx = seen_tx.clone();
        j.submit(JobKind::Compare, move |c| {
            tx.send(("compare1", c.cancelled())).unwrap();
            Ok(JobOutput::Test(1))
        });
        j.submit(JobKind::Align, move |c| {
            seen_tx.send(("align", c.cancelled())).unwrap();
            Ok(JobOutput::Test(3))
        });
        j.submit(JobKind::Compare, |_| Ok(JobOutput::Test(2)));
        let mut got = run_all(&mut j);
        got.sort_by_key(|(_, o)| match o {
            JobOutput::Test(n) => *n,
            _ => 0,
        });
        assert_eq!(
            got,
            vec![
                (JobKind::Compare, JobOutput::Test(2)),
                (JobKind::Align, JobOutput::Test(3)),
            ]
        );
        let seen: Vec<_> = seen_rx.try_iter().collect();
        assert_eq!(seen, [("compare1", true), ("align", false)]);
    }

    #[test]
    fn rapid_submits_of_one_kind_run_one_at_a_time_and_only_the_latest_runs_next() {
        let mut j = Jobs::stepped();
        let (log_tx, log_rx) = mpsc::channel::<&'static str>();
        let log = log_tx.clone();
        j.submit(JobKind::Nested, move |c| {
            log.send(if c.cancelled() {
                "first saw it was superseded"
            } else {
                "first ran on"
            })
            .unwrap();
            Ok(JobOutput::Test(1))
        });
        for (n, name) in [(2, "second ran"), (3, "third ran")] {
            let log = log_tx.clone();
            j.submit(JobKind::Nested, move |_| {
                log.send(name).unwrap();
                Ok(JobOutput::Test(n))
            });
        }
        assert_eq!(j.running(JobKind::Nested), 1, "the others wait");
        assert_eq!(j.running_or_queued(), vec![JobKind::Nested]);
        assert!(outputs(&mut j).is_empty());

        assert_eq!(run_all(&mut j), vec![(JobKind::Nested, JobOutput::Test(3))]);
        let order: Vec<_> = log_rx.try_iter().collect();
        assert_eq!(
            order,
            ["first saw it was superseded", "third ran"],
            "the second never ran"
        );
    }

    #[test]
    fn superseding_drops_the_waiting_request_too() {
        let mut j = Jobs::stepped();
        let (ran_tx, ran_rx) = mpsc::channel::<()>();
        j.submit(JobKind::Compare, |_| Ok(JobOutput::Test(1)));
        j.submit(JobKind::Compare, move |_| {
            ran_tx.send(()).unwrap();
            Ok(JobOutput::Test(2))
        });
        j.supersede(JobKind::Compare);
        assert!(run_all(&mut j).is_empty());
        assert!(ran_rx.try_recv().is_err(), "the waiting request never runs");
    }

    #[test]
    fn bump_drops_the_in_flight_result_and_cancels_it() {
        let mut j = Jobs::default();
        let (tx, rx) = mpsc::channel::<()>();
        let (seen_tx, seen_rx) = mpsc::channel::<bool>();
        j.submit(JobKind::Align, move |c| {
            rx.recv().unwrap();
            seen_tx.send(c.cancelled()).unwrap();
            Ok(JobOutput::Test(1))
        });
        j.supersede(JobKind::Align);
        tx.send(()).unwrap();
        let got = wait_for_outputs(&mut j, Duration::from_secs(5));
        assert!(got.is_empty());
        assert!(seen_rx.recv().unwrap(), "the running thread saw it");
    }

    #[test]
    fn running_or_queued_reports_kinds_until_their_output_is_received() {
        let mut j = Jobs::stepped();
        assert!(j.running_or_queued().is_empty());
        j.submit(JobKind::LoadKo, |_| Ok(JobOutput::Test(1)));
        assert_eq!(j.running_or_queued(), vec![JobKind::LoadKo]);
        j.run_started();
        assert_eq!(
            j.running_or_queued(),
            vec![JobKind::LoadKo],
            "finished, not received"
        );
        assert_eq!(outputs(&mut j), vec![(JobKind::LoadKo, JobOutput::Test(1))]);
        assert!(j.running_or_queued().is_empty());
    }

    #[test]
    fn result_pending_ignores_a_superseded_job_that_is_still_running() {
        let mut j = Jobs::stepped();
        assert!(!j.result_pending(JobKind::Align));
        j.submit(JobKind::Align, |_| Ok(JobOutput::Test(1)));
        assert!(j.result_pending(JobKind::Align));
        j.supersede(JobKind::Align);
        assert!(!j.result_pending(JobKind::Align));
        assert_eq!(
            j.running_or_queued(),
            vec![JobKind::Align],
            "the old job still runs"
        );
        j.submit(JobKind::Align, |_| Ok(JobOutput::Test(2)));
        assert!(j.result_pending(JobKind::Align));
        assert_eq!(run_all(&mut j), vec![(JobKind::Align, JobOutput::Test(2))]);
        assert!(!j.result_pending(JobKind::Align), "handed out");
    }

    #[test]
    fn an_injected_panic_takes_the_place_of_the_next_job_of_its_kind_only() {
        let mut j = Jobs::stepped();
        j.panic_next(JobKind::Compare);
        j.submit(JobKind::Align, |_| Ok(JobOutput::Test(1)));
        j.submit(JobKind::Compare, |_| Ok(JobOutput::Test(2)));
        assert_eq!(
            run_all(&mut j),
            vec![
                (JobKind::Align, JobOutput::Test(1)),
                (
                    JobKind::Compare,
                    JobOutput::Panicked("injected failure".into())
                ),
            ]
        );
        j.submit(JobKind::Compare, |_| Ok(JobOutput::Test(3)));
        assert_eq!(
            run_all(&mut j),
            vec![(JobKind::Compare, JobOutput::Test(3))]
        );
    }

    #[test]
    fn a_panicking_job_is_reported_not_lost() {
        let mut j = Jobs::default();
        j.submit(JobKind::Compare, |_| panic!("boom"));
        let got = wait_for_outputs(&mut j, Duration::from_secs(5));
        assert!(matches!(
            got.as_slice(),
            [(JobKind::Compare, JobOutput::Panicked(m))] if m.contains("boom")
        ));
    }
}
