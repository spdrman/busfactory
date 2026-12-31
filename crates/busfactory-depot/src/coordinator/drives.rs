use std::collections::BTreeMap;
use std::time::Duration;

use busfactory_depot_core::bus::BusInfo;
use busfactory_depot_core::drive_life::{
    assemble, choose_rating, parse_smartctl, weekly_writes, DriveLife, Sample, DAY_MS,
};
use busfactory_depot_core::io_attribution::DiskRate;
use rusqlite::{params, OptionalExtension};

use super::{lock, Coordinator, LOAD_TTL_MS};

const READ_LIMIT: Duration = Duration::from_secs(180);

impl Coordinator {
    fn stored(&self, key: &str) -> Option<String> {
        self.readers
            .get()
            .ok()?
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    fn store_value(&self, key: &str, value: &str) {
        let written = lock(&self.db).execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        );
        if let Err(e) = written {
            tracing::warn!(error = %e, key, "could not journal the drive numbers");
        }
    }

    fn drive_reading_failed(&self, bus: &str, why: String) {
        tracing::warn!(bus, why = %why, "could not read the drives");
        if self.news(&format!("drive_read:{bus}"), &why) {
            self.audit(
                "coordinator",
                "drive_read_failed",
                bus,
                serde_json::json!({ "why": why }),
            );
        }
    }

    pub async fn read_drives(&self) {
        const KEEP_SAMPLES: usize = 400;
        let config = self.config();
        if !config.buses.values().any(|bus| bus.drive_counters) {
            return;
        }
        let buses = tokio::time::timeout(Duration::from_secs(15), self.live_buses(None))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        for bus in buses {
            let Some(declared) = config
                .buses
                .get(&bus.hostname)
                .or_else(|| config.buses.get(&bus.id))
                .filter(|declared| declared.drive_counters)
            else {
                continue;
            };
            let now = self.clock.now_ms();
            let life_key = format!("drive_life:{}", bus.id);
            let last_read = self
                .stored(&life_key)
                .and_then(|text| serde_json::from_str::<Vec<DriveLife>>(&text).ok())
                .and_then(|life| life.iter().map(|drive| drive.read_at_ms).max());
            if last_read.is_some_and(|at| now.saturating_sub(at) < DAY_MS) {
                continue;
            }
            let Some(image) = config.fleet.smartctl_image.clone() else {
                self.drive_reading_failed(&bus.id, "fleet.smartctl_image is not set".to_owned());
                continue;
            };
            let Some(engine) = self.engine_for(&bus.hostname) else {
                self.drive_reading_failed(
                    &bus.id,
                    format!(
                        "no engine address for {} in fleet.bus_engines",
                        bus.hostname
                    ),
                );
                continue;
            };
            let devices: Vec<String> = {
                let known = lock(&self.hardware);
                known
                    .get(&bus.id)
                    .or_else(|| known.get(&bus.hostname))
                    .map(|hardware| {
                        hardware
                            .storage
                            .iter()
                            .map(|device| format!("/dev/{}", device.name))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            if devices.is_empty() {
                continue;
            }
            let answer = tokio::time::timeout(READ_LIMIT, engine.read_drives(&image, &devices))
                .await
                .unwrap_or_else(|_| Err(format!("no answer within {}s", READ_LIMIT.as_secs())));
            let output = match answer {
                Ok(output) => output,
                Err(why) => {
                    self.drive_reading_failed(&bus.id, why);
                    continue;
                }
            };
            let readings: Vec<_> = output
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .filter_map(|line| parse_smartctl(line).ok())
                .collect();
            if readings.is_empty() {
                self.drive_reading_failed(
                    &bus.id,
                    "the reader printed nothing smartctl could be read from".to_owned(),
                );
                continue;
            }
            let mut life = Vec::with_capacity(readings.len());
            for reading in &readings {
                let samples_key = format!("drive_samples:{}:{}", bus.id, reading.device);
                let mut samples: Vec<Sample> = self
                    .stored(&samples_key)
                    .and_then(|text| serde_json::from_str(&text).ok())
                    .unwrap_or_default();
                if let Some(written_bytes) = reading.written_bytes {
                    samples.push(Sample {
                        at_ms: now,
                        read_bytes: reading.read_bytes.unwrap_or(0),
                        written_bytes,
                    });
                    let surplus = samples.len().saturating_sub(KEEP_SAMPLES);
                    samples.drain(..surplus);
                    self.store_value(
                        &samples_key,
                        &serde_json::to_string(&samples).unwrap_or_default(),
                    );
                }
                let rated = choose_rating(
                    declared.drive_tbw.get(&reading.device).copied(),
                    reading.model.as_deref(),
                );
                life.push(assemble(
                    reading,
                    rated.as_ref(),
                    &weekly_writes(&samples),
                    now,
                ));
            }
            self.store_value(&life_key, &serde_json::to_string(&life).unwrap_or_default());
            self.settled(&format!("drive_read:{}", bus.id));
        }
    }

    pub async fn drive_metrics(&self) -> String {
        let reply = self.buses().await;
        reply
            .drive_life
            .iter()
            .flat_map(|(id, drives)| {
                let name = reply
                    .buses
                    .iter()
                    .find(|bus| &bus.id == id)
                    .map_or(id.as_str(), |bus| bus.hostname.as_str());
                busfactory_depot_core::drive_life::prometheus_lines(name, drives)
            })
            .map(|line| line + "\n")
            .collect()
    }

    pub fn report_disk_rates(&self, bus: &str, mut rates: Vec<DiskRate>) {
        const MAX_BUSES: usize = 256;
        const MAX_RATES: usize = 64;
        let mut known = lock(&self.disk_rates);
        if known.len() < MAX_BUSES || known.contains_key(bus) {
            rates.truncate(MAX_RATES);
            known.insert(bus.to_string(), (rates, self.clock.now_ms()));
        }
    }

    pub(super) fn drive_life(&self, buses: &[BusInfo]) -> BTreeMap<String, Vec<DriveLife>> {
        let config = self.config();
        let now = self.clock.now_ms();
        let rates = lock(&self.disk_rates).clone();
        buses
            .iter()
            .filter(|bus| {
                config
                    .buses
                    .get(&bus.hostname)
                    .or_else(|| config.buses.get(&bus.id))
                    .is_some_and(|declared| declared.drive_counters)
            })
            .filter_map(|bus| {
                let mut life: Vec<DriveLife> =
                    serde_json::from_str(&self.stored(&format!("drive_life:{}", bus.id))?).ok()?;
                let fresh = rates
                    .get(&bus.id)
                    .filter(|(_, at)| now.saturating_sub(*at) <= LOAD_TTL_MS);
                for drive in &mut life {
                    drive.rate = fresh.and_then(|(found, _)| {
                        found.iter().find(|r| r.device == drive.device).cloned()
                    });
                }
                Some((bus.id.clone(), life))
            })
            .collect()
    }
}
