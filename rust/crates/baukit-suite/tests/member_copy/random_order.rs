//! Random hub changes, deliveries and reads. In the end the copy is what the hub says, also when
//! the hub gave up on the last events and only the next listing can tell.

use std::{collections::BTreeSet, sync::Arc};

use baukit_suite::platform::{
    OrganizationRole,
    member_copy::{HeldPage, MemberDirectory as _},
};
use proptest::{prelude::*, strategy::ValueTree as _, test_runner::TestRunner};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::world::{ACME, TestResult, UMBRELLA, World};

const CASES: usize = 40;
const PEOPLE: [&str; 3] = ["alice", "bob", "carol"];
const ORGANIZATIONS: [Uuid; 2] = [ACME, UMBRELLA];

#[derive(Clone, Debug)]
enum Step {
    /// Adds or removes a member, or gives them another role, and queues the event.
    Change(usize, usize, u8),
    /// Delivers one of the waiting events, in any order.
    Deliver(usize),
    /// Asks for a listing.
    Ask(usize),
    /// Reads a person beside the other steps, held at its first page.
    ReadPerson(usize),
    /// Runs the next job beside the other steps, held after this many pages.
    StartJob(usize),
    /// Lets one of the held reads go on and waits for its end.
    Finish(usize),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let step = prop_oneof![
        3 => (0..2_usize, 0..3_usize, 0..4_u8).prop_map(|(o, p, role)| Step::Change(o, p, role)),
        3 => any::<usize>().prop_map(Step::Deliver),
        1 => (0..2_usize).prop_map(Step::Ask),
        2 => (0..3_usize).prop_map(Step::ReadPerson),
        3 => (0..3_usize).prop_map(Step::StartJob),
        3 => any::<usize>().prop_map(Step::Finish),
    ];
    proptest::collection::vec(step, 5..60)
}

type Read = (HeldPage, JoinHandle<Result<(), String>>);

#[derive(Default)]
struct Run {
    events: Vec<(Uuid, &'static str)>,
    reads: Vec<Read>,
}

impl Run {
    async fn step(&mut self, world: &Arc<World>, step: &Step) -> TestResult {
        match *step {
            Step::Change(organization, person, role) => {
                let (organization, person) = (ORGANIZATIONS[organization], PEOPLE[person]);
                match role {
                    0 | 1 => world.hub.remove(organization, person).await,
                    2 => world.allow(organization, &[person]).await,
                    _ => {
                        let admin = OrganizationRole::Admin;
                        world.hub.allow(organization, person, admin).await;
                    }
                }
                self.events.push((organization, person));
            }
            Step::Deliver(index) if !self.events.is_empty() => {
                let (organization, person) = self.events.remove(index % self.events.len());
                world.membership_event(organization, person).await?;
            }
            Step::Ask(organization) => {
                world.ask_for_listing(ORGANIZATIONS[organization]).await?;
            }
            Step::ReadPerson(person) => {
                let mut page = world.hub.hold_page(0).await;
                let copy = Arc::clone(&world.copy);
                let person = PEOPLE[person];
                let read = tokio::spawn(async move {
                    copy.read_person(person)
                        .await
                        .map_err(|error| error.to_string())
                });
                page.reached().await;
                self.reads.push((page, read));
            }
            Step::StartJob(pages) => {
                let mut page = world.hub.hold_page(pages).await;
                let mut job = world.start_job();
                tokio::select! {
                    () = page.reached() => self.reads.push((page, job)),
                    result = &mut job => result??,
                }
            }
            Step::Finish(index) if !self.reads.is_empty() => {
                finish(self.reads.remove(index % self.reads.len())).await?;
            }
            Step::Deliver(_) | Step::Finish(_) => {}
        }
        Ok(())
    }
}

async fn finish((page, read): Read) -> TestResult {
    page.release();
    Ok(read.await??)
}

/// The fake puts one organization on a page.
async fn role_at_hub(
    world: &World,
    organization: Uuid,
    person: &str,
) -> TestResult<Option<OrganizationRole>> {
    let mut cursor: Option<String> = None;
    loop {
        let hub = &world.hub;
        let page = hub
            .organizations_for_subject(person, cursor.as_deref())
            .await?;
        let found = page
            .items
            .iter()
            .find(|item| item.organization_id == organization);
        if let Some(item) = found {
            return Ok(Some(item.account_role));
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            return Ok(None);
        }
    }
}

async fn copy_is_the_hub(world: &World, steps: &[Step]) -> TestResult {
    for organization in ORGANIZATIONS {
        let mut expected = BTreeSet::new();
        for person in PEOPLE {
            let mut connection = world.pool.acquire().await?;
            let access = world
                .copy
                .access(&mut connection, organization, person)
                .await?;
            assert!(!access.read_pending);
            let role = role_at_hub(world, organization, person).await?;
            assert_eq!(access.role, role, "{person} in {organization}: {steps:?}");
            if role.is_some() {
                expected.insert(person.to_owned());
            }
        }
        let members = world.members(organization).await?;
        assert_eq!(members, expected.into_iter().collect::<Vec<_>>());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_copy_ends_as_the_hub_after_any_order_of_events_and_reads() -> TestResult {
    let world = Arc::new(World::new().await?);
    for organization in ORGANIZATIONS {
        world.allow(organization, &["alice"]).await;
        world.ask_for_listing(organization).await?;
    }
    world.run_jobs().await?;
    let mut runner = TestRunner::deterministic();
    for case in 0..CASES {
        let steps = steps()
            .new_tree(&mut runner)
            .map_err(|reason| reason.to_string())?
            .current();
        let mut run = Run::default();
        for step in &steps {
            run.step(&world, step).await?;
        }
        while let Some(read) = run.reads.pop() {
            finish(read).await?;
        }
        if case % 2 == 0 {
            for (organization, person) in run.events {
                world.membership_event(organization, person).await?;
            }
        } else {
            for organization in ORGANIZATIONS {
                world.ask_for_listing(organization).await?;
            }
        }
        world.run_jobs().await?;
        copy_is_the_hub(&world, &steps).await?;
    }
    baukit_test::assertions::check();
    Ok(())
}
