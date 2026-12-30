use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot_conformance::cases::FLEET;
use busfactory_depot_conformance::chaos::Chaos;
use busfactory_depot_conformance::{run_case, Ending, Failure, Fixture, Staged, IDS};
use busfactory_depot_core::bus::Availability;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::driver::{Driver, DriverErrorKind};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::report::{FinalReport, LogStream};
use busfactory_depot_core::resources::ResourceRequest;

struct FakeFixture {
    clock: Arc<FakeClock>,
    fake: Arc<FakeDriver>,
    chaos: Mutex<Arc<Chaos>>,
}

impl FakeFixture {
    fn new() -> Self {
        let clock = Arc::new(FakeClock::default());
        let fake = Arc::new(FakeDriver::new(clock.clone()));
        fake.add_bus("a", ResourceRequest::parse("16", "64GiB").unwrap());
        let chaos = Mutex::new(Arc::new(Chaos::new(fake.clone())));
        Self { clock, fake, chaos }
    }
}

#[async_trait]
impl Fixture for FakeFixture {
    fn chaos(&self) -> Arc<Chaos> {
        self.chaos.lock().unwrap().clone()
    }

    async fn restricted(&self) -> Staged<Arc<dyn Driver>> {
        Err("the fake cannot declare fewer capabilities yet")
    }

    async fn rebuild(&self) -> Staged<()> {
        Err("the fake cannot be rebuilt on the same state yet")
    }

    async fn second_instance(&self) -> Staged<Arc<dyn Driver>> {
        Err("the fake cannot be a second instance on the same state yet")
    }

    async fn finish(&self, name: &str, ending: Ending) -> Staged<()> {
        match ending {
            Ending::Exit(code) => {
                self.fake.finish(name, code);
                Ok(())
            }
            Ending::Signal(_) => Err("the fake cannot end a job by a signal yet"),
        }
    }

    async fn produce(&self, _: &str, _: &[(&str, &[u8])], _: &[&str]) -> Staged<()> {
        Err("the fake keeps no files yet")
    }

    async fn emit(&self, name: &str, lines: &[(LogStream, String)]) -> Staged<()> {
        if lines.iter().any(|(stream, _)| *stream == LogStream::Stderr) {
            return Err("the fake emits stdout only yet");
        }
        for (_, data) in lines {
            self.fake.push_log(name, data);
        }
        Ok(())
    }

    async fn report(&self, _: &str) -> Staged<Option<FinalReport>> {
        Err("the fake has no runner side to report yet")
    }

    async fn lose_next_answer(&self) -> Staged<()> {
        self.fake.fail_next_create(DriverErrorKind::Ambiguous);
        Ok(())
    }

    async fn side_effects_of(&self, _: &str) -> Staged<usize> {
        Err("the fake counts creates, not creates per name, yet")
    }

    async fn plant_foreign(&self) -> Staged<String> {
        Err("the fake cannot hold a foreign job yet")
    }

    async fn survives(&self, name: &str) -> Staged<bool> {
        Ok(self.fake.has_service(name))
    }

    async fn is_running(&self, name: &str) -> Staged<bool> {
        Ok(self.fake.has_service(name))
    }

    async fn wedge_stop(&self, name: &str, wedged: bool) -> Staged<()> {
        if wedged {
            self.fake.stick_removal(name);
        } else {
            self.fake.unstick_removal(name);
        }
        Ok(())
    }

    async fn pass_time(&self, ms: u64) -> Staged<()> {
        self.clock.advance(ms);
        Ok(())
    }

    async fn lose_bus(&self, bus: &str, lost: bool) -> Staged<()> {
        let availability = if lost {
            Availability::Down
        } else {
            Availability::Ready
        };
        self.fake.set_availability(bus, availability);
        Ok(())
    }

    async fn residue(&self) -> Staged<Vec<String>> {
        Err("the fake tracks no residue yet")
    }

    async fn records(&self) -> Staged<String> {
        Err("the fake keeps no records to read yet")
    }

    async fn fill_spool(&self, _: bool) -> Staged<()> {
        Err("the fake has no spool to fill yet")
    }
}

async fn settle(id: &str) {
    match run_case(id, &FakeFixture::new()).await {
        Ok(()) => {}
        Err(Failure::Skipped(why)) => panic!("{id} was skipped: {why}"),
        Err(Failure::Broke(what)) => panic!("{id}: {what}"),
    }
}

macro_rules! cases {
    ($($test:ident => $id:literal),+ $(,)?) => {
        $(
            #[tokio::test]
            async fn $test() {
                settle($id).await;
            }
        )+
    };
}

cases! {
    c01_launch_then_found_by_name_922 => "C01",
    c02_second_launch_is_already_exists_922 => "C02",
    c03_lost_answer_settles_by_inspect_922 => "C03",
    c04_only_this_fleets_work_922 => "C04",
    c05_exit_codes_are_the_commands_own_922 => "C05",
    c06_output_in_order_resumes_and_says_what_a_cap_cut_922 => "C06",
    c07_stop_ok_only_when_stopped_922 => "C07",
    c08_stop_after_the_end_and_when_absent_922 => "C08",
    c09_deadline_is_timed_out_922 => "C09",
    c10_refuses_what_it_declares_it_cannot_do_922 => "C10",
    c11_rebuilt_driver_finds_the_running_job_922 => "C11",
    c12_files_come_back_with_digests_922 => "C12",
    c13_a_planted_secret_stays_out_922 => "C13",
    c14_a_lost_bus_is_down_not_missing_922 => "C14",
    c15_nothing_left_behind_922 => "C15",
    k1_link_drops_during_launch_922 => "K1",
    k2_link_drops_during_the_run_922 => "K2",
    k3_driver_killed_mid_run_922 => "K3",
    k4_the_bus_goes_away_922 => "K4",
    k5_two_instances_launch_the_same_name_922 => "K5",
    k6_cancel_races_the_end_922 => "K6",
    k7_executor_slower_than_the_pass_budget_922 => "K7",
    k8_the_spool_disk_fills_922 => "K8",
}

#[test]
fn the_suite_has_all_23_cases_and_the_fleet_name_is_stable_922() {
    assert_eq!(IDS.len(), 23);
    assert_eq!(FLEET, "conformance");
}
