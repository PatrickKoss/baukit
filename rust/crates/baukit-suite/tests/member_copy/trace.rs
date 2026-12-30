//! The MemberCopy trace test.
//!
//! Random hub changes, events and reads of one organization, one step at a time. A read stays held
//! at a page while other steps overtake it. With `BAUKIT_TRACE_DIR` set, every seed writes
//! `MemberCopy/member_copy-<seed>.ndjson`, which `models/trace-check.sh` checks against
//! `MemberCopyTrace.tla`.

use std::{collections::VecDeque, sync::Arc};

use baukit_suite::platform::member_copy::{HeldPage, MemberCopyError};
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::world::{TestResult, World};

const MODEL: &str = "MemberCopy";
const SEEDS: u64 = 24;
const STEPS: usize = 80;
/// The model's number of the request that names nobody.
const EVERYBODY: u32 = 0;
const PEOPLE: [u32; 3] = [1, 2, 3];
const LAST: u32 = 3;
const NAMES: [&str; 3] = ["alice", "bob", "carol"];
const JOB: &str = "job";
const SIGN_INS: [&str; 2] = ["r1", "r2"];

struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }
}

#[derive(Clone, Copy, Default)]
struct Person {
    member: bool,
    seat: bool,
    erased: bool,
}

/// A read whose latest page is held.
struct Read {
    slot: &'static str,
    /// The person it reads, or [`EVERYBODY`].
    who: u32,
    /// The last person about whom its pages say something.
    asked: u32,
    /// Whether the last page names a person.
    found: bool,
    /// Whether a listing was stored since the read started.
    overtaken: bool,
    page: HeldPage,
    task: JoinHandle<Result<(), String>>,
}

impl Read {
    fn new(
        slot: &'static str,
        who: u32,
        page: HeldPage,
        task: JoinHandle<Result<(), String>>,
    ) -> Self {
        Self {
            slot,
            who,
            asked: 0,
            found: false,
            overtaken: false,
            page,
            task,
        }
    }
}

struct Walk {
    world: Arc<World>,
    organization: Uuid,
    seed: u64,
    people: [Person; 3],
    on: bool,
    events: VecDeque<(u32, &'static str)>,
    switches: u32,
    listed_once: bool,
    reads: Vec<Read>,
    sink: SelectedTraceSink,
}

fn index(person: u32) -> usize {
    usize::try_from(person - 1).expect("a person of the model")
}

impl Walk {
    async fn new(world: &Arc<World>, seed: u64, random: &mut Random) -> TestResult<Self> {
        let walk = Self {
            world: Arc::clone(world),
            organization: Uuid::new_v4(),
            seed,
            people: PEOPLE.map(|_| {
                let member = random.below(2) == 0;
                Person {
                    member,
                    seat: member,
                    erased: false,
                }
            }),
            on: true,
            events: VecDeque::new(),
            switches: 0,
            listed_once: false,
            reads: Vec::new(),
            sink: SelectedTraceSink::from_env(TraceRun::new("member_copy", seed)?),
        };
        walk.tell_the_hub().await;
        Ok(walk)
    }

    fn name(&self, person: u32) -> String {
        format!("{}-{}", NAMES[index(person)], self.seed)
    }

    fn number(&self, name: &str) -> u32 {
        PEOPLE
            .into_iter()
            .find(|person| self.name(*person) == name)
            .unwrap_or(EVERYBODY)
    }

    fn listed(&self, person: u32) -> bool {
        let Person { member, seat, .. } = self.people[index(person)];
        self.on && member && seat
    }

    async fn tell_the_hub(&self) {
        for person in PEOPLE {
            let name = self.name(person);
            if self.listed(person) {
                self.world.allow(self.organization, &[&name]).await;
            } else {
                self.world.hub.remove(self.organization, &name).await;
            }
        }
    }

    async fn open(&self) -> TestResult<Vec<u32>> {
        let open: Vec<String> = sqlx::query_scalar(
            "SELECT suite_subject FROM platform_member_requests WHERE organization_id = $1",
        )
        .bind(self.organization)
        .fetch_all(&self.world.pool)
        .await?;
        Ok(open.iter().map(|name| self.number(name)).collect())
    }

    async fn members(&self) -> TestResult<Vec<u32>> {
        let members = self.world.members(self.organization).await?;
        Ok(members.iter().map(|name| self.number(name)).collect())
    }

    async fn change(&mut self, person: u32, leaves: bool) {
        let state = &mut self.people[index(person)];
        if !state.member {
            state.member = true;
            self.events.push_back((person, "membership"));
            trace_event!(self.sink, model: MODEL, node: "hub", event: "Join",
                args: { person: person }, state: {});
        } else if leaves {
            if state.seat {
                self.events.push_back((person, "seat"));
            }
            self.events.push_back((person, "membership"));
            state.member = false;
            state.seat = false;
            trace_event!(self.sink, model: MODEL, node: "hub", event: "Leave",
                args: { person: person }, state: {});
        } else {
            state.seat = !state.seat;
            self.events.push_back((person, "seat"));
            trace_event!(self.sink, model: MODEL, node: "hub", event: "Seat",
                args: { person: person }, state: {});
        }
        self.tell_the_hub().await;
    }

    async fn switch(&mut self) {
        self.on = !self.on;
        self.switches += 1;
        self.tell_the_hub().await;
        trace_event!(self.sink, model: MODEL, node: "hub", event: "Switch", args: {}, state: {});
    }

    /// Takes the oldest event of the lane that `pick` falls on. A person's lane keeps its order.
    fn take_event(&mut self, pick: usize) -> Option<(u32, &'static str)> {
        let lane = *self.events.get(pick.checked_rem(self.events.len())?)?;
        let oldest = self.events.iter().position(|event| *event == lane)?;
        self.events.remove(oldest)
    }

    async fn deliver(&mut self, pick: usize) -> TestResult {
        let Some((person, lane)) = self.take_event(pick) else {
            return Ok(());
        };
        if self.people[index(person)].erased {
            return Ok(());
        }
        let name = self.name(person);
        if lane == "seat" {
            self.world.seat_event(self.organization, &name).await?;
        } else {
            self.world
                .membership_event(self.organization, &name)
                .await?;
        }
        trace_event!(self.sink, model: MODEL, node: "inbox", event: "Request",
            args: { person: person, lane: lane }, state: { open: self.open().await? });
        Ok(())
    }

    async fn deliver_switch(&mut self) -> TestResult {
        if self.switches > 0 {
            self.switches -= 1;
            self.world.organization_event(self.organization).await?;
            trace_event!(self.sink, model: MODEL, node: "inbox", event: "RequestEverybody",
                args: {}, state: { open: self.open().await? });
        }
        Ok(())
    }

    async fn lose(&mut self, pick: usize) {
        if let Some((person, lane)) = self.take_event(pick) {
            trace_event!(self.sink, model: MODEL, node: "hub", event: "Lose",
                args: { person: person, lane: lane }, state: {});
        }
    }

    async fn erase(&mut self, person: u32) -> TestResult {
        if self.people[index(person)].erased {
            return Ok(());
        }
        self.people[index(person)].erased = true;
        self.world.erase(&self.name(person)).await?;
        trace_event!(self.sink, model: MODEL, node: "product", event: "Erase",
            args: { person: person },
            state: { open: self.open().await?, members: self.members().await? });
        Ok(())
    }

    fn is_running(&self, slot: &str) -> bool {
        self.reads.iter().any(|read| read.slot == slot)
    }

    /// Runs the next job. The copy reads a person alone when that takes fewer calls than a listing.
    async fn start_job(&mut self) -> TestResult {
        if self.is_running(JOB) {
            return Ok(());
        }
        let who = match self.open().await?.as_slice() {
            [person] if self.listed_once => *person,
            _ => EVERYBODY,
        };
        let page = self.world.hub.hold_page(0).await;
        let task = self.world.start_job();
        self.first_page(Read::new(JOB, who, page, task)).await
    }

    /// Reads a person beside the jobs, as a product does after a sign-in.
    async fn start_sign_in(&mut self, slot: &'static str, person: u32) -> TestResult {
        if self.is_running(slot) || !self.listed_once {
            return Ok(());
        }
        let page = self.world.hub.hold_page(0).await;
        let copy = Arc::clone(&self.world.copy);
        let name = self.name(person);
        let task = tokio::spawn(async move {
            match copy.read_person(&name).await {
                Ok(()) | Err(MemberCopyError::Contested) => Ok(()),
                Err(error) => Err(error.to_string()),
            }
        });
        self.first_page(Read::new(slot, person, page, task)).await
    }

    async fn first_page(&mut self, mut read: Read) -> TestResult {
        tokio::select! {
            () = read.page.reached() => self.trace_start(read).await,
            result = &mut read.task => result??,
        }
        Ok(())
    }

    async fn trace_start(&mut self, read: Read) {
        trace_event!(self.sink, model: MODEL, node: read.slot, event: "Start",
            args: { read: read.slot, person: read.who }, state: {});
        self.trace_page(read).await;
    }

    /// The fake puts one person on a page, so a page tells of everybody up to that person, and the
    /// last page of everybody who is left.
    async fn trace_page(&mut self, mut read: Read) {
        let (named, last) = if read.who == EVERYBODY {
            let mut rest = PEOPLE
                .into_iter()
                .filter(|person| *person > read.asked && self.listed(*person));
            let named = rest.next();
            (
                named,
                named.filter(|_| rest.next().is_some()).unwrap_or(LAST),
            )
        } else {
            (
                Some(read.who).filter(|person| self.listed(*person)),
                read.who,
            )
        };
        read.asked = last;
        read.found = named.is_some();
        trace_event!(self.sink, model: MODEL, node: read.slot, event: "Page",
            args: { read: read.slot, last: last },
            state: { named: named.unwrap_or(EVERYBODY) });
        self.reads.push(read);
    }

    /// Lets a held read go on to its next page or to its end.
    ///
    /// Somebody whom the hub names nowhere has no organization to compare, so their read counts for
    /// the running listing although an earlier one overtook it. The model drops such a read. The
    /// step waits until the job is over, when both do the same.
    async fn go_on(&mut self, pick: usize) -> TestResult {
        let Some(chosen) = pick.checked_rem(self.reads.len()) else {
            return Ok(());
        };
        let read = &self.reads[chosen];
        if read.overtaken && !read.found && self.is_running(JOB) && read.slot != JOB {
            return Ok(());
        }
        let Read {
            slot,
            who,
            asked,
            page,
            mut task,
            overtaken,
            ..
        } = self.reads.remove(chosen);
        let mut next = self.world.hub.hold_page(0).await;
        page.release();
        let ended = tokio::select! {
            () = next.reached() => false,
            result = &mut task => {
                result??;
                true
            }
        };
        let has_every_page = who != EVERYBODY || asked == LAST;
        if has_every_page {
            if who == EVERYBODY {
                self.listed_once = true;
                self.reads
                    .iter_mut()
                    .for_each(|other| other.overtaken = true);
            }
            trace_event!(self.sink, model: MODEL, node: slot, event: "Write",
                args: { read: slot },
                state: { open: self.open().await?, members: self.members().await? });
        }
        let read = Read::new(slot, who, next, task);
        match (ended, has_every_page) {
            (true, true) => {}
            (true, false) => return Err("a read ended before its last page".into()),
            (false, true) => self.trace_start(read).await,
            (false, false) => {
                self.trace_page(Read {
                    asked,
                    overtaken,
                    ..read
                })
                .await
            }
        }
        Ok(())
    }

    async fn abort_sign_in(&mut self, slot: &'static str) {
        if let Some(position) = self.reads.iter().position(|read| read.slot == slot) {
            let read = self.reads.remove(position);
            read.task.abort();
            let _ = read.task.await;
            trace_event!(self.sink, model: MODEL, node: slot, event: "Abort",
                args: { read: slot }, state: {});
        }
    }

    async fn step(&mut self, random: &mut Random) -> TestResult {
        let pick = random.below(1_000);
        let person = PEOPLE[random.below(PEOPLE.len())];
        let slot = SIGN_INS[random.below(SIGN_INS.len())];
        match random.below(40) {
            0..=8 => self.change(person, pick.is_multiple_of(2)).await,
            9..=16 => self.deliver(pick).await?,
            17..=21 => self.start_job().await?,
            22..=25 => self.start_sign_in(slot, person).await?,
            26..=35 => self.go_on(pick).await?,
            36 => self.deliver_switch().await?,
            37 if pick.is_multiple_of(2) => self.switch().await,
            37 => self.lose(pick).await,
            38 => self.abort_sign_in(slot).await,
            _ if pick.is_multiple_of(4) => self.erase(person).await?,
            _ => {}
        }
        Ok(())
    }

    /// Delivers what is left and reads until nobody waits for an answer.
    async fn settle(&mut self) -> TestResult {
        while !self.events.is_empty() {
            self.deliver(0).await?;
        }
        while self.switches > 0 {
            self.deliver_switch().await?;
        }
        while !self.reads.is_empty() || !self.open().await?.is_empty() {
            self.start_job().await?;
            for read in 0..SIGN_INS.len() + 1 {
                self.go_on(read).await?;
            }
        }
        self.world.run_jobs().await
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn member_copy_trace_matches_the_model() -> TestResult {
    let world = Arc::new(World::new().await?);
    for seed in 1..=SEEDS {
        let mut random = Random(seed);
        let mut walk = Walk::new(&world, seed, &mut random).await?;
        for _ in 0..STEPS {
            walk.step(&mut random).await?;
        }
        walk.switch().await;
        walk.settle().await?;
        let expected: Vec<u32> = PEOPLE
            .into_iter()
            .filter(|person| walk.listed(*person) && !walk.people[index(*person)].erased)
            .collect();
        assert_eq!(walk.members().await?, expected, "seed {seed}");
        walk.sink.finish().await?;
    }
    Ok(())
}
